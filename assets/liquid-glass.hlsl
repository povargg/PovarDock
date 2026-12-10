Texture2D<float4> scene : register(t0);
SamplerState sceneSampler : register(s0);
RWTexture2D<unorm float4> outputSurface : register(u0);

cbuffer Surface : register(b0) {
    float4 shape;       // width, height, radius, pixels per DIP
    float4 optics;      // refraction, distortion, dispersion, edge (0..1)
    float4 tint;        // straight palette sRGB RGB and alpha
    float4 uvOriginX;   // UV origin.xy and x axis.xy
    float4 uvY;          // UV y axis.xy and native window clipping.z
};

cbuffer BlurSurface : register(b1) {
    float4 blurAxisCenter; // axis x/y and normalized center weight
    float4 blurOffsets0;
    float4 blurOffsets1;
    float4 blurWeights0;
    float4 blurWeights1;
};

float3 toLinear(float3 c) {
    c = max(c, 0.0);
    return lerp(c / 12.92, pow((c + 0.055) / 1.055, 2.4), step(0.04045, c));
}

float3 toSrgb(float3 c) {
    c = max(c, 0.0);
    return lerp(c * 12.92, 1.055 * pow(c, 1.0 / 2.4) - 0.055, step(0.0031308, c));
}

float roundedDistance(float2 p, float2 halfSize, float radius) {
    float2 q = abs(p) - halfSize + radius;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - radius;
}

float3 bevelField(float2 p, float2 halfSize, float radius, float width) {
    // Smooth reflection across the panel axes when a thick bevel approaches the center.
    float axisWidth = width * 0.25;
    float2 axis = saturate(abs(p) / axisWidth);
    float2 remainder = 1.0 - axis;
    float2 position = abs(p) + 0.5 * axisWidth * remainder * remainder;
    float2 inset = halfSize - position;
    float sideDepth = min(inset.x, inset.y);

    // Inward contours grow rounder with depth. Intersect the inward rounded
    // rectangle at this pixel, solving its corner circle for the contour depth.
    const float growth = 1.5;
    float sideRadius = radius + growth * sideDepth;
    float2 relative = inset - radius;
    const float rate = 1.0 + growth;
    const float a = 2.0 * rate * rate - growth * growth;
    float b = rate * (relative.x + relative.y) + radius * growth;
    float c = dot(relative, relative) - radius * radius;
    float cornerDepth = (b + sqrt(max(b * b - a * c, 0.0))) / a;
    float depth = abs(inset.x - inset.y) < sideRadius ? cornerDepth : sideDepth;

    float2 corner = max(depth * rate - relative, 0.0);
    float2 normal = corner * rsqrt(max(dot(corner, corner), 1.0e-8));
    return float3(normal * sign(p) * axis, max(depth, 0.0));
}

float4 blurSample(float2 uv) {
    // SRGB SRVs decode before the sampler filters, so these values are already linear.
    return scene.SampleLevel(sceneSampler, uv, 0);
}

// First horizontal pass, then vertical. Pairing adjacent Gaussian taps uses the linear sampler.
[numthreads(8, 8, 1)]
void blur(uint3 thread : SV_DispatchThreadID) {
    uint width, height;
    outputSurface.GetDimensions(width, height);
    if (thread.x >= width || thread.y >= height) return;

    float2 texel = 1.0 / float2(width, height);
    float2 uv = (float2(thread.xy) + 0.5) * texel;
    float2 axis = blurAxisCenter.xy * texel;
    float4 center = blurSample(uv) * blurAxisCenter.z;
    float4 sum = center;
    [unroll] for (int i = 0; i < 4; ++i) {
        float offset = blurOffsets0[i];
        float weight = blurWeights0[i];
        [branch] if (weight > 0.000001) {
            sum += (blurSample(uv + axis * offset) + blurSample(uv - axis * offset)) * weight;
        }
    }
    [unroll] for (int j = 0; j < 4; ++j) {
        float offset = blurOffsets1[j];
        float weight = blurWeights1[j];
        [branch] if (weight > 0.000001) {
            sum += (blurSample(uv + axis * offset) + blurSample(uv - axis * offset)) * weight;
        }
    }
    outputSurface[thread.xy] = float4(toSrgb(sum.rgb), sum.a);
}

[numthreads(8, 8, 1)]
void main(uint3 thread : SV_DispatchThreadID) {
    uint width, height;
    outputSurface.GetDimensions(width, height);
    if (thread.x >= width || thread.y >= height) return;

    float2 pixel = (float2(thread.xy) + 0.5) / float2(width, height);
    float2 halfSize = shape.xy * 0.5;
    float2 p = (pixel - 0.5) * shape.xy;
    float radius = min(shape.z, min(halfSize.x, halfSize.y));
    float dist = roundedDistance(p, halfSize, radius);
    bool nativeClip = uvY.z > 0.5;
    if (!nativeClip && dist >= 0.0) {
        outputSurface[thread.xy] = 0.0;
        return;
    }

    float pxPerDip = max(shape.w, 0.25);
    float edgeWidth = lerp(1.0, min(shape.x, shape.y) * 0.46, saturate(optics.w));
    float edgeStrength = smoothstep(0.0, 0.12, saturate(optics.w));
    float3 bevel = bevelField(p, halfSize, radius, edgeWidth);
    float edgeT = (1.0 - smoothstep(0.0, edgeWidth, bevel.z)) * edgeStrength;
    float2 normal = bevel.xy;
    float warp = optics.x * optics.y;
    float bevelGain = (1.5 + 13.0 * optics.x) * (0.25 + 0.75 * optics.y) * warp;
    // Limit the gain before applying the spatial profile to avoid a band wherever the displacement hits a cap.
    float excessGain = max(bevelGain - 14.5, 0.0);
    bevelGain = min(bevelGain, 14.5) + excessGain / (1.0 + excessGain / 7.5);
    float2 bevelDeflect = normal * edgeT * bevelGain;

    // A gentle convex center and a stronger, smooth bevel bend the same field.
    float2 centerDeflect = -p / max(halfSize, 1.0) * (0.75 + 2.0 * optics.x) * (1.0 - edgeT) * warp;
    float2 displacement = centerDeflect + bevelDeflect;
    float2 dipToUv = pxPerDip / float2(width, height);
    float2 localUv = pixel + displacement * dipToUv;
    float2 baseUv = uvOriginX.xy + uvOriginX.zw * localUv.x + uvY.xy * localUv.y;

    float3 color;
    if (optics.z <= 0.0001) {
        color = scene.SampleLevel(sceneSampler, baseUv, 0).rgb;
    } else {
        float dispersionPx = optics.z * (0.25 + 2.0 * optics.x) * (0.25 + 0.75 * edgeT);
        float2 split = displacement * (dispersionPx * rsqrt(1.0 + dot(displacement, displacement))) / float2(width, height);
        float2 splitUv = uvOriginX.zw * split.x + uvY.xy * split.y;
        float3 red = scene.SampleLevel(sceneSampler, baseUv + splitUv, 0).rgb;
        float3 green = scene.SampleLevel(sceneSampler, baseUv, 0).rgb;
        float3 blue = scene.SampleLevel(sceneSampler, baseUv - splitUv, 0).rgb;
        color = float3(red.r, green.g, blue.b);
    }

    float tintAmount = saturate(tint.a);
    color = lerp(color, toLinear(tint.rgb), tintAmount);

    float3 light = normalize(float3(-0.45, -0.65, 0.8));
    float bevelNormalZ = sqrt(saturate(1.0 - edgeT * edgeT * 0.9));
    float fresnel = pow(saturate(1.0 - bevelNormalZ), 3.5);
    float highlight = pow(saturate(dot(normalize(float3(normal * edgeT, bevelNormalZ)), light)), 18.0) * edgeT;
    float neutralGlint = fresnel * 0.13 + highlight * 0.18;
    color = saturate(color + neutralGlint);

    float alpha = nativeClip ? 1.0 : 1.0 - smoothstep(-1.0 / pxPerDip, 0.0, dist);
    float3 encoded = toSrgb(saturate(color));
    outputSurface[thread.xy] = float4(encoded.bgr * alpha, alpha);
}
