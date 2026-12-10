<p align="center">
  <img src="assets/povardock-icon.png" width="112" alt="PovarDock-Symbol">
</p>

<h1 align="center">PovarDock</h1>

<p align="center">Ein anpassbares Dock und ein App-Launcher für Windows 11</p>

<p align="center">
  <a href="README.md">English</a> · <a href="README.ru.md">Русский</a> · <strong>Deutsch</strong>
</p>

<p align="center">
  <a href="https://github.com/povargg/PovarDock/releases/latest"><img alt="Aktuelle Version" src="https://img.shields.io/github/v/release/povargg/PovarDock?style=flat-square&amp;color=4f87ff"></a>
  <a href="LICENSE"><img alt="MIT-Lizenz" src="https://img.shields.io/badge/license-MIT-4f87ff?style=flat-square"></a>
  <img alt="Windows 11 x64" src="https://img.shields.io/badge/windows-11%20x64-24334d?style=flat-square">
</p>

<p align="center">
  <a href="https://github.com/povargg/PovarDock/releases/latest/download/povardock-x64.exe"><strong>Für Windows x64 herunterladen</strong></a>
  ·
  <a href="https://github.com/povargg/PovarDock/releases">Versionshinweise</a>
</p>

## Grundlegende Informationen zur Anwendung

Die Anwendung wurde entwickelt, um das Standardsuchmenü von Windows 11 zu
ersetzen und es bequemer und schneller zu machen. Damit kann man nicht nur
eine Anwendung starten, sondern auch schnell Berechnungen durchführen oder
die passenden Emojis für eine Nachricht in einem Messenger finden. Auch das
Dock, seine Farbdesigns und die Tastenkombinationen lassen sich an den
eigenen Geschmack anpassen. Im Unterschied zur Standardsuche von Windows
bietet das Dock auch die Möglichkeit, mit der in den Einstellungen
angegebenen Tastenkombination schnell zwischen virtuellen Desktops zu
wechseln. Im Vergleich zum standardmäßigen Desktopwechsel in Windows
funktioniert diese Methode schneller und lässt Wallpaper Engine beim Wechsel
nicht flackern.

> [!CAUTION]
> Windows kann die Anwendung als gefährlich einstufen und versuchen, sie zu
> blockieren. Das könnte damit zusammenhängen, dass die Anwendung auf die
> Funktion zum Wechseln zwischen virtuellen Desktops zugreift. Wenn das
> Antivirenprogramm die Datei `povardock-x64.exe` aus dem offiziellen
> Release blockiert hat, muss diese Datei in den Antivireneinstellungen
> zugelassen werden, damit die Anwendung richtig funktioniert!
>
> P.S. Ich werde versuchen, in nächster Zeit eine Lösung zu finden, aber
> vorerst ist es leider so, wie es ist.

| Funktion | Was möglich ist |
| --- | --- |
| **Launcher** | <kbd>Alt</kbd>+<kbd>Leertaste</kbd> öffnet die Suche nach Apps, Dateien, Fenstern und Emojis. Dort lassen sich auch Befehle ausführen, Rechnungen lösen und Websuchen starten. |
| **Dock und Infobereich** | Apps lassen sich anheften und anordnen. Wenn der Mauszeiger über einem App-Symbol steht, lässt sich das gewünschte Fenster anhand der Vorschau auswählen. Auch Sprunglisten sind im Dock verfügbar. Bereiche, Bildschirm und Eckenradius sind einstellbar. Das Dock kann sichtbar bleiben oder sich automatisch ausblenden. |
| **Systemfunktionen** | Im Dock gibt es Uhr, Lautstärke, Mediensteuerung, Akkustand, WLAN und Bluetooth. Im Energiemenü stehen Energiesparmodus, Neustart und Herunterfahren zur Auswahl. |
| **Designs** | Zur Auswahl stehen unter anderem Gruvbox, Tokyo Night, Nord, Catppuccin und Rosé Pine. Farbe und Hintergrund lassen sich anpassen. Bei Liquid Glass sind auch Rand, Lichtbrechung und Transparenz einstellbar. |
| **Virtuelle Desktops** | Mit den Pfeilen neben der Nummer oder mit **Alt + 1–9** lässt sich der Desktop wechseln. Mit zusätzlicher **Umschalttaste** wechselt das aktive Fenster mit. Das Tastenkürzel erstellt fehlende Desktops bis zum gewählten Ziel. Auf dem letzten Desktop legt der rechte Pfeil einen weiteren an. Die Modifikatortasten sind unter **Settings → General** einstellbar. |
| **Portable Anwendung** | Dock, Launcher und Einstellungen stecken in derselben ausführbaren Datei. Unter **Settings → About** lässt sich nach neuen Versionen von PovarDock suchen. |

> [!NOTE]
> Unter **Settings → Appearance → Liquid Glass → Live refraction** lassen sich
> Live-Unschärfe, Lichtbrechung und Farbdispersion einschalten. Auf Screenshots
> bleibt das Glas sichtbar, wenn das Aufnahmeprogramm eine andere Methode als
> Desktop Duplication verwendet. Für Aufnahmen mit Desktop Duplication lässt
> sich **Live refraction** abschalten. Das Dock verwendet dann Windows Acrylic.

## Installation

1. Laden Sie `povardock-x64.exe` von der [Seite der aktuellen Version](https://github.com/povargg/PovarDock/releases/latest) herunter.
2. Verschieben Sie die Datei in einen Ordner mit Schreibzugriff, etwa `%LOCALAPPDATA%\Programs\PovarDock`, und führen Sie sie aus.
3. Legen Sie unter **Settings** das Tastenkürzel für den Launcher fest und wählen Sie, ob die Anwendung mit Windows gestartet werden soll. Standardmäßig öffnet <kbd>Alt</kbd>+<kbd>Leertaste</kbd> den Launcher.

Zum Ersetzen einer älteren portablen Version beenden Sie PovarDock über das Symbol
im Infobereich und ersetzen Sie die ausführbare Datei im selben Ordner. Weitere
Updates stehen unter **About** zur Verfügung. Die Datei `SHA256SUMS.txt` ist
dem Release zur Überprüfung des Downloads beigefügt.

## Aus dem Quellcode kompilieren

Für den Build werden Windows x64, die in `rust-toolchain.toml` angegebene
Rust-Toolchain, die Visual Studio C++ Build Tools für MSVC und der
Shader-Compiler `fxc.exe` aus dem Windows SDK benötigt. Falls das Verzeichnis
des Compilers nicht in `PATH` enthalten ist, setzen Sie `GPUI_FXC_PATH` auf
den Pfad zu `fxc.exe`.

```powershell
cargo build --locked --release -p wisp --bin wisp
.\scripts\package-release.ps1 -Executable .\target\release\wisp.exe -OutputDirectory .\dist
cargo test --workspace --locked
```

Beim Paketieren werden `dist\povardock-x64.exe` und `dist\SHA256SUMS.txt` erstellt.

Der Release-Workflow wird durch Tags für stabile Versionen ausgelöst. Passen Sie
die Version in beiden Cargo-Manifesten an, aktualisieren Sie `Cargo.lock` und
verwenden Sie einen passenden Tag wie `v0.9.1`.

## Herkunft und Lizenz

PovarDock basiert auf [Wisp](https://github.com/SumirSeth/wisp) von Sumir Seth
und weiteren Mitwirkenden. Der ursprüngliche Urheberrechtshinweis und die
[MIT-Lizenz](LICENSE) liegen dem Quellcode bei.

PovarDock enthält außerdem Emoji-Daten aus Gemoji und Unicode CLDR sowie Symbole
von Lucide. [Hinweis zu Gemoji](assets/LICENSE-GEMOJI) · [Hinweis zu Unicode](assets/LICENSE-CLDR) · [Hinweis zu Lucide](settings/assets/icons/LICENSE-LUCIDE).
