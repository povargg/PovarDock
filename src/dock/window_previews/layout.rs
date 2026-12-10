//! Popup layout in device-independent pixels. DWM uses the same geometry in physical pixels.

use windows::Win32::Foundation::{POINT, RECT, SIZE};

use super::super::logic;

const PAD: i32 = 8;
const GAP: i32 = 6;
const CARD_WIDTH: i32 = 190;
const MIN_CARD_WIDTH: i32 = 130;
const CARD_HEIGHT: i32 = 130;
const TITLE_HEIGHT: i32 = 25;
const FOOTER_HEIGHT: i32 = 21;
const MAX_COLUMNS: i32 = 4;

pub(in crate::dock) struct Layout {
    pub width: i32,
    pub height: i32,
    pub capacity: usize,
    pub paged: bool,
    grid: Option<Grid>,
}

struct Grid {
    columns: i32,
    card_width: i32,
}

impl Layout {
    pub fn fit(count: usize, available: SIZE, list_width: i32) -> Option<Self> {
        if count == 0 || available.cx <= 2 * PAD {
            return None;
        }
        let columns = ((available.cx - 2 * PAD + GAP) / (MIN_CARD_WIDTH + GAP))
            .min(MAX_COLUMNS)
            .min(count as i32);
        let rows = |footer: i32| ((available.cy - 2 * PAD - footer + GAP) / (CARD_HEIGHT + GAP)).max(0);
        if columns != 0 {
            let paged = count > (columns * rows(0)) as usize;
            let footer = if paged { FOOTER_HEIGHT } else { 0 };
            let rows = rows(footer).min(count.div_ceil(columns as usize) as i32);
            if rows != 0 {
                let card_width = ((available.cx - 2 * PAD - (columns - 1) * GAP) / columns).min(CARD_WIDTH);
                return Some(Self {
                    width: 2 * PAD + columns * card_width + (columns - 1) * GAP,
                    height: 2 * PAD + rows * CARD_HEIGHT + (rows - 1) * GAP + footer,
                    capacity: ((columns * rows) as usize).min(count),
                    paged,
                    grid: Some(Grid { columns, card_width }),
                });
            }
        }
        let list_rows = |footer| logic::window_list_rows(available.cy - footer, 1.0, logic::LIST_PAD.1);
        let paged = count > list_rows(0);
        let footer = if paged { FOOTER_HEIGHT } else { 0 };
        let capacity = list_rows(footer).min(count);
        (capacity != 0).then_some(Self {
            width: list_width.max(140).min(available.cx),
            height: (2.0 * logic::LIST_PAD.1 + capacity as f32 * logic::LIST_ROW) as i32 + footer,
            capacity,
            paged,
            grid: None,
        })
    }

    pub fn card(&self, index: usize) -> RECT {
        let index = index as i32;
        if let Some(grid) = &self.grid {
            let left = PAD + index % grid.columns * (grid.card_width + GAP);
            let top = PAD + index / grid.columns * (CARD_HEIGHT + GAP);
            RECT {
                left,
                top,
                right: left + grid.card_width,
                bottom: top + CARD_HEIGHT,
            }
        } else {
            let left = logic::LIST_PAD.0 as i32;
            let top = logic::LIST_PAD.1 as i32 + index * logic::LIST_ROW as i32;
            RECT {
                left,
                top,
                right: self.width - left,
                bottom: top + logic::LIST_ROW as i32,
            }
        }
    }

    pub fn title(&self, index: usize) -> RECT {
        let mut rect = self.card(index);
        if self.grid.is_some() {
            rect.left += GAP;
            rect.right -= GAP;
            rect.bottom = rect.top + TITLE_HEIGHT;
        }
        rect
    }

    pub fn thumbnail(&self, index: usize) -> Option<RECT> {
        self.grid.as_ref()?;
        let mut rect = self.card(index);
        rect.left += GAP;
        rect.right -= GAP;
        rect.top += TITLE_HEIGHT;
        rect.bottom -= GAP;
        Some(rect)
    }

    pub fn footer(&self) -> RECT {
        RECT {
            left: PAD,
            top: self.height - FOOTER_HEIGHT,
            right: self.width - PAD,
            bottom: self.height,
        }
    }

    pub fn hit(&self, point: POINT, scale: f32, shown: usize) -> Option<usize> {
        (0..shown).find(|&index| {
            let rect = pixels(self.card(index), scale);
            (rect.left..rect.right).contains(&point.x) && (rect.top..rect.bottom).contains(&point.y)
        })
    }
}

pub(super) fn pixels(rect: RECT, scale: f32) -> RECT {
    let px = |n| (n as f32 * scale).round() as i32;
    RECT {
        left: px(rect.left),
        top: px(rect.top),
        right: px(rect.right),
        bottom: px(rect.bottom),
    }
}

pub(super) fn contain(area: RECT, size: SIZE) -> Option<RECT> {
    let width = area.right - area.left;
    let height = area.bottom - area.top;
    if size.cx <= 0 || size.cy <= 0 || width <= 0 || height <= 0 {
        return None;
    }
    let scale = (f64::from(width) / f64::from(size.cx)).min(f64::from(height) / f64::from(size.cy));
    let image_width = (f64::from(size.cx) * scale).round().max(1.0) as i32;
    let image_height = (f64::from(size.cy) * scale).round().max(1.0) as i32;
    let left = area.left + (width - image_width) / 2;
    let top = area.top + (height - image_height) / 2;
    Some(RECT {
        left,
        top,
        right: left + image_width,
        bottom: top + image_height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_single_preview_has_a_clickable_thumbnail() {
        let layout = Layout::fit(1, SIZE { cx: 640, cy: 320 }, 230).unwrap();
        assert_eq!(layout.capacity, 1);
        assert!(!layout.paged);
        let thumbnail = layout.thumbnail(0).expect("thumbnail for the single window");
        let center = POINT {
            x: (thumbnail.left + thumbnail.right) / 2,
            y: (thumbnail.top + thumbnail.bottom) / 2,
        };
        assert_eq!(layout.hit(center, 1.0, 1), Some(0));
    }

    #[test]
    fn fits_several_previews_in_the_work_area_and_uses_the_same_rects_for_clicks() {
        let bounds = SIZE { cx: 640, cy: 320 };
        let layout = Layout::fit(6, bounds, 230).unwrap();
        assert_eq!(layout.capacity, 6);
        assert!(!layout.paged);
        assert!(layout.width <= bounds.cx && layout.height <= bounds.cy);
        for scale in [1.0, 1.25, 1.5, 2.0] {
            for index in 0..6 {
                let rect = pixels(layout.card(index), scale);
                let center = POINT {
                    x: (rect.left + rect.right) / 2,
                    y: (rect.top + rect.bottom) / 2,
                };
                assert_eq!(layout.hit(center, scale, 6), Some(index));
                assert_eq!(
                    layout.hit(
                        POINT {
                            x: rect.right,
                            y: center.y
                        },
                        scale,
                        6
                    ),
                    None
                );
            }
        }
    }

    #[test]
    fn large_groups_page_and_short_monitors_keep_clickable_titles() {
        let bounds = SIZE { cx: 620, cy: 320 };
        let grid = Layout::fit(30, bounds, 200).unwrap();
        assert!(grid.paged && grid.capacity > 1 && grid.capacity < 30);
        assert!(grid.height <= bounds.cy);
        let list = Layout::fit(4, SIZE { cx: 600, cy: 84 }, 200).unwrap();
        assert!(list.paged && list.capacity >= 2);
        assert!(list.thumbnail(0).is_none());
        assert!(Layout::fit(4, SIZE { cx: 600, cy: 10 }, 200).is_none());
    }

    #[test]
    fn portrait_and_wide_sources_fit_without_distortion() {
        let area = RECT {
            left: 6,
            top: 25,
            right: 206,
            bottom: 125,
        };
        assert_eq!(
            contain(area, SIZE { cx: 1600, cy: 400 }),
            Some(RECT {
                left: 6,
                top: 50,
                right: 206,
                bottom: 100,
            })
        );
        assert_eq!(
            contain(area, SIZE { cx: 400, cy: 800 }),
            Some(RECT {
                left: 81,
                top: 25,
                right: 131,
                bottom: 125,
            })
        );
        assert_eq!(contain(area, SIZE::default()), None);
    }
}
