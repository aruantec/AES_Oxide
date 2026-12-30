<h1 align="center"><a href="https://www.aruantec.com/"><img src="screenshots/aes-oxide.svg" width="300" alt="AES Oxide"></a></h1>

<p align="center">
  <strong>Multi-system emulator and music player for Windows and Linux</strong><br>
  <a href="https://www.aruantec.com/">www.aruantec.com</a> ·
  <a href="https://github.com/aruantec/AES_Oxide/releases/latest">Download AES Oxide</a> ·
  <a href="#screenshots">Screenshots</a> ·
  <a href="#controls">Controls</a> ·
  <a href="#build">Build from source</a>
</p>

AES Oxide brings console games, arcade games and music into one desktop library. Browse by
system, launch a game from its box art and pick up where you left off with a save state.
Switch to the music player to play an album or watch a visualizer react to the sound.

## AruanGI (Aruan Game Intelligence)

Open a system or import games to start background matching. The metadata editor
shows game details, modes and a source link. Look in the images tab for Banner
and Gameplay images when the catalogue supplies them. The carousel updates as
missing titles and covers arrive. Select a game to see its banner fade in behind
the cover. If there is no banner, AES uses a gameplay image or keeps the usual
glow. Manual edits are preserved.

AES uses its existing ROM databases, then checks the system and title against
[GameDB](https://github.com/LizardByte/GameDB). The new online adapter requests
short title buckets, game IDs and IGDB image files. Set `ARUANGI_OFFLINE=1` to
limit this adapter to cached data. Existing AES cover searches remain separate.
The local cover model compares small image samples from labelled examples.
If a match is ambiguous, AES leaves the existing metadata alone.

Cargo pins [AruanGI](https://github.com/aruantec/AES_GI) in `Cargo.lock`.
After pushing an AruanGI update, run `cargo update -p aruangi` in AES and
commit the updated lockfile to use that revision in CI.

## Licensing

The AES Oxide frontend and [AES Companion](https://github.com/aruantec/AES_Companion)
use the [MIT License](LICENSE). The current revisions of [AruanGI](https://github.com/aruantec/AES_GI)
and [AruanNR](https://github.com/aruantec/AES_NR) use
[PolyForm Noncommercial 1.0.0](https://polyformproject.org/licenses/noncommercial/1.0.0).
The embedded emulator cores have their own licenses. For builds that include
[PolyForm Noncommercial 1.0.0](https://polyformproject.org/licenses/noncommercial/1.0.0)
cores, commercial use of those cores requires separate permission unless
the license permits that use. See the [distribution notices](THIRD_PARTY_NOTICES.md)
and the core revisions in [Cargo.lock](Cargo.lock) for the applicable terms.

## AruanNR

During a built-in PlayStation session, open **Render Settings** and enable
**Neural reconstruction** in the **AruanNR** card. Try **3D** for polygon
scenes, **Pre-rendered** for painted backgrounds and **Pixel Art** for sprites.
**Protect text** favors single-pixel strokes. **Reduce dithering** softens
low-contrast checkerboards. PSX reconstruction uses the current frame only.
It works on native frames and scaled hardware output. The controls become
available after the display GPU successfully builds the shader.

**Contours (xBRZ-style)** follows diagonal edges and **Curves (ScaleFX-style)**
rounds sprite corners. These original filters have their own implementations
and can differ from their namesakes. Select either as a PSX profile, or use
**Picture → Shader** with AruanNR off in other systems. Nearest texture
sampling gives the filters clean source pixels. The filters bypass neural
processing and preserve the original frame at native display size.

During a built-in PlayStation 2 or GameCube session, open **Render Settings**
with the sliders button. Start at **2×** internal resolution, enable **AruanNR**
and adjust **Strength**. The header shows the current input and display sizes.
The effect is off by default and replaces the selected display shader while active.
**Temporal reconstruction** checks motion against the preceding raw picture
and uses it only where it offers a better-positioned sample. AES checks both
shader pipelines on the active display GPU. Unsupported switches are disabled
and saved preferences are preserved. If only spatial reconstruction is
available, AES skips frame history.
**Frame generation (2×)** is optional for both cores. It needs temporal
reconstruction, nonzero strength and a successful GPU pipeline check.
It estimates an intermediate picture on spare display refreshes from two
consecutive raw pictures. It works best with small motions and adds a
presentation delay. A 60 Hz screen cannot display 120 distinct pictures
per second. The FPS readout counts real source frames. **Output** counts
distinct frame draws including generated frames, before compositor drops.
On PS2, **Speed** measures emulated time against wall time. Generating
more pictures does not accelerate the core or produce additional sound.
The status shows which mode is drawing. Resume after loading a state or
changing resolution to refresh the picture. Enlarge the window if the panel
reports downsampling only. The output follows the display size. Internal
resolution and the game's simulation rate remain independent of the filter.

The embedded [AruanNR shader](src/emulation/anr.wgsl), its original weights,
[PSX profiles](src/emulation/anr_psx.wgsl), [pixel filters](src/emulation/anr_pixel.wgsl), [temporal pass](src/emulation/anr_temporal.wgsl)
and [frame generation](src/emulation/anr_generate.wgsl)
are licensed separately under [PolyForm Noncommercial 1.0.0](https://polyformproject.org/licenses/noncommercial/1.0.0).

**Performance overlay** shows the live internal resolution multiplier for
cores that report it, including changes in Auto mode. Set **Overlay size**
from 100% to 200% to resize the text, panel and graph across systems.

## Launch progress

AES switches to the game view during startup. The status shows the current
stage. For PSX ZIP and 7z discs the progress bar measures extracted bytes.
Other loaders show activity until the first frame arrives.

## PlayStation HD textures

In a built-in AruanPSX session, open **Render Settings → PlayStation → HD Textures**.
Choose a fixed **2×** or higher internal resolution for testing. Auto also
works while the scaled GPU renderer is active.

1. Enable **Dump textures** and visit the scene you want to change. Turn
   dumping off afterwards. Animated pages can generate many files.
2. Select **Open dumps** and copy a PNG into **Open replacements**. Each
   256×256 page can contain several textures. Keep its filename, transparency
   and layout. Enlarge the whole square by an integer factor from 1 to 16.
3. Enable **Texture replacement**. AES checks active pages for changes
   during play. Delete the replacement or switch it off to see the original.

AES saves the replacement preference. Dumping resets when the game closes.
The folders live under `Emulators/PSX/AruanPSX/textures/<game name>/` in
the AES data folder. The filename identifies the page contents and palette,
so changing either can produce a new file. Replacement affects textured
GPU draws only. Native 1× rendering, video playback and savestates keep
the original game data.

## Compressed PlayStation discs

The built-in AruanPSX handler reads ZIP (stored or deflated) and 7z directly.
RAR uses an installed 7-Zip or compatible bsdtar. TAR and compressed TAR
require a compatible system tar. Use one disc per archive, with the CUE
and its BIN tracks together, a CloneCD image, a single raw BIN or a PS1 PBP.
Use separate archives for separate discs. Encrypted archives are unsupported.
Allow space for one temporary extraction (up to 1500 MiB and 256 entries).
The extracted files are removed when the session ends. Memory cards and
save slots use the archive filename, so a separate extracted copy has
its own saves. Library scanning uses the archive name without extracting it.

## Supported systems

The following Rust cores run inside AES.

| Core | Systems | Features |
|---|---|---|
| [AruanGEN](https://github.com/aruantec/AES_GEN) | Mega Drive / Genesis, 32X, Sega CD, Saturn, Dreamcast, NAOMI, Atomiswave | Boot Sega CD games without a BIOS. Add supported arcade sets to the Dreamcast library and AES detects the board. |
| [AruanPS2](https://github.com/aruantec/AES_PS2) | PlayStation 2 (experimental) | Built-in startup or a user-supplied BIOS, controller input, save states and F9 dumps. |
| [AruanGCX](https://github.com/aruantec/AES_GCX) | GameCube (experimental) | Firmware-free boot, GPU rendering, automatic or fixed 1×–4× resolution, filters, save states and F9 dumps. |
| [AruanPSP](https://github.com/aruantec/AES_PSP) | PlayStation Portable (experimental) | Built into AES. Supports selected PSP games without firmware, resolution scaling, save states and frame dumps. |
| [AruanNEX](https://github.com/aruantec/AES_NEX) | NES, Super Nintendo, Nintendo 64, Game Boy Advance, Nintendo 3DS | Use automatic resolution scaling on N64 and 3DS. Choose how to arrange the two 3DS screens. |
| [AruanPSX](https://github.com/aruantec/AES_PSX) | PlayStation | Start with the built-in AES-PSX BIOS or select your own dump. Choose automatic or fixed rendering resolution. |
| [AruanCPSX](https://github.com/aruantec/AES_CPS-X) | Capcom CPS-1, CPS-2, CPS-3 | Play arcade sets with QSound support and insert credits with Select. |
| [AruanArcade](https://github.com/aruantec/AES_Arcade) | CPS-1, CPS-2, CPS-3, NAOMI, Atomiswave, SSV, Neo Geo MVS, Namco System 12 | Tested in Dyna Gear, Mutation Nation, Pulstar, Blazing Star, Tekken 3 and Soulcalibur. System 12 audio and protected MVS cartridges remain unsupported. |
| [AruanModelX](https://github.com/aruantec/AES_ModelX) | Sega Model 1, 2 and 3 (experimental) | Partial board support. Several titles stop during initialization or have incomplete graphics and sound. |

**Which build should I use?** [Version 0.1.2](https://github.com/aruantec/AES_Oxide/releases/tag/v0.1.2)
includes AruanNEX, AruanPSX and AruanCPSX. For AruanGEN,
[build the current branch](#build). Bring your own games and check the
[system requirements and file formats](#built-in-emulation-cores) before importing them.

## Screenshots

Select a screenshot to see the full AES window.

<table>
  <tr>
    <td width="50%" align="center"><a href="screenshots/dolphin-blue.webp"><img src="screenshots/dolphin-blue.webp" alt="Dolphin Blue running on Atomiswave in AES Oxide" width="100%"></a><br><strong>Dolphin Blue</strong><br>Atomiswave</td>
    <td width="50%" align="center"><a href="screenshots/soulcalibur.webp"><img src="screenshots/soulcalibur.webp" alt="Soulcalibur running on Dreamcast in AES Oxide" width="100%"></a><br><strong>Soulcalibur</strong><br>Dreamcast</td>
  </tr>
  <tr>
    <td width="50%" align="center"><a href="screenshots/panzer-dragoon.webp"><img src="screenshots/panzer-dragoon.webp" alt="Panzer Dragoon Zwei running on Sega Saturn in AES Oxide" width="100%"></a><br><strong>Panzer Dragoon Zwei</strong><br>Sega Saturn</td>
    <td width="50%" align="center"><a href="screenshots/zero-gunner-2.webp"><img src="screenshots/zero-gunner-2.webp" alt="Zero Gunner 2 running on NAOMI in AES Oxide" width="100%"></a><br><strong>Zero Gunner 2</strong><br>NAOMI</td>
  </tr>
  <tr>
    <td width="50%" align="center"><a href="screenshots/n64-majora.webp"><img src="screenshots/n64-majora.webp" alt="The Legend of Zelda: Majora’s Mask running on Nintendo 64 in AES Oxide" width="100%"></a><br><strong>The Legend of Zelda: Majora’s Mask</strong><br>Nintendo 64</td>
    <td width="50%" align="center"><a href="screenshots/3ds-kirby.webp"><img src="screenshots/3ds-kirby.webp" alt="Kirby: Planet Robobot running on Nintendo 3DS in AES Oxide" width="100%"></a><br><strong>Kirby: Planet Robobot</strong><br>Nintendo 3DS</td>
  </tr>
  <tr>
    <td width="50%" align="center"><a href="screenshots/psx-crash.webp"><img src="screenshots/psx-crash.webp" alt="Crash Bandicoot: Warped running on PlayStation in AES Oxide" width="100%"></a><br><strong>Crash Bandicoot: Warped</strong><br>PlayStation</td>
    <td width="50%" align="center"><a href="screenshots/cps2-mvsf.webp"><img src="screenshots/cps2-mvsf.webp" alt="Marvel Super Heroes vs. Street Fighter running on Capcom CPS-2 in AES Oxide" width="100%"></a><br><strong>Marvel Super Heroes vs. Street Fighter</strong><br>Capcom CPS-2</td>
  </tr>
</table>

## Playing in AES

- **Game library** — Look up artwork and metadata, choose an emulator for each system in
  **Settings → Emulation**, and right-click a game to adjust its options.
- **Save states** — Press `F5` to save, `F6` to change slots and `F7` to load.
- **Graphics** — Saturn, Dreamcast and Nintendo 64 can send frames directly to the display
  through the GPU. On Saturn and Dreamcast, choose a smoothing filter for 2D artwork or
  keep the game's original look.
- **External emulators** — Choose an available external handler in the system's
  settings card: Xenia for Xbox 360, RPCS3 for PlayStation 3 and Eden for Switch.

## Music and media

Scan local folders, edit track metadata, import or export playlists and adjust playback
with ReplayGain and the equalizer. Paste a public YouTube song link using **Add URL**
or import a YouTube playlist using **Add Playlist**. Playback uses the built-in
[innertube-rs](https://github.com/caya8205-2/innertube-rs) client.

Right-click an album and choose **Album Feed**. Enter a YouTube playlist link,
channel link or @handle. Check the album name beneath the field and press Enter.
AES updates that album hourly while open. Channels show newest uploads first.
Playlists follow the published order. A shared video link with a list parameter
also works. AES keeps tracks missing from the listing unless YouTube confirms
they are private or removed. Local files and unrelated links stay in the album.

Use **Refresh Album Feed** to check immediately, **Edit Album Feed** to change
sources or **Disconnect Album Feed** to stop updates and keep the tracks.

The visualizer feeds the current audio spectrum to shaders through a
512-pixel texture on `iChannel0`.

![Music library with album artwork, playback controls and spectrum analyzer](screenshots/music-view.png)

<details>
<summary>Audio settings and music visualizer</summary>

![Audio settings with ReplayGain and playback options](screenshots/settings.png)

![Spectrum-reactive shader background with clock widget](screenshots/shader-view.png)

</details>

## Controls

### Global

| Key | Function |
|---|---|
| `F12` | Toggle fullscreen — entering is instant, exiting shows a confirmation prompt |
| `Esc` | Layered back-out: close prompt → close search → exit game-fullscreen → ask to close emulator → fullscreen prompt → navigate back → ask to exit the app (Main view) |
| `Backspace` | Back navigation |
| `Ctrl+F` | Focus search (album filter, item search, or the emulation pill) |
| `Ctrl+R` | Cycle repeat mode (Off → All → One) |
| Media keys | `⏯` play/pause · `⏹` stop · `⏭`/`⏮` next/previous track — active while the window is focused |

### Music view

| Key | Function |
|---|---|
| `←` `→` `↑` `↓` | Navigate the card grid / album strip |
| `Shift` + arrows | Reorder the selection (cards or albums) |
| `Ctrl+A` | Select all in the owning list |
| `Delete` | Delete the selection (with confirmation) |
| `Tab` | Cycle keyboard ownership between the album strip and the card grid |
| `Enter` | Activate like a double-click — open the album / play the track |
| `Alt` (clean tap) | Cycle the cover layout (carousel → vertical → horizontal) |
| `Ctrl` + `↑`/`↓` | Volume ±5% |
| `Ctrl` + `←`/`→` | Seek ∓5s / ±5s |
| `1`–`9` | Activate the numbered main-menu entries (Main view only) |

### Re/Decompilation view

A curated catalog of decomp, recomp and disassembly projects (zeldaret, n64decomp, pret, RSDK,
devilution and friends). Each card shows the game's box art (fetched once via the same image
pipeline that powers emulation covers, then cached under `Decomps/covers/`), install state,
and the band's refresh button checks `pushed_at` on every repo and flags updates. Install/Update
downloads the project's latest release build for your OS when it publishes one (DevilutionX,
OpenGOAL, Zelda64Recomp and friends ship real binaries); projects that don't publish releases
fall back to the source zipball — those still need the project's own toolchain and a baserom.
Installs land in `Decomps/` under the app data directory.

| Key | Function |
|---|---|
| `←` `→` `↑` `↓` | Navigate the project grid |
| `Enter` | Run the card's action — Install / Update / Open folder |
| `Esc` | Back to the main menu |

### Emulation view

| Key | Function |
|---|---|
| `←` `→` `↑` `↓` | Navigate the section strip / ROM card grid — the strip stays navigable while a game is captured |
| `Shift` + arrows | Reorder sections or ROMs |
| `Ctrl+A` | Select all on the owning list |
| `Delete` | Remove selected ROMs (with confirmation) |
| `Tab` | Cycle keyboard ownership between the section strip and the ROM grid — while capturing, switches back to the list |
| `Enter` | Open the selected section / launch the selected ROM — or return to the running game's capture |
| `Ctrl+S` | Switch between the capture viewport and the ROM list (the ⇄ band button) |
| `Ctrl+E` | Toggle capture fullscreen (same as double-clicking the capture) |
| `Ctrl+M` | Toggle the input tunnel — clicks/keys over the capture reach the emulator; `Esc` also releases it |
| `Ctrl+Q` | Ask to close the running emulator (same prompt as the power button) |
| `Esc` | Release the input tunnel → exit game-fullscreen → ask to close the emulator |
| `F12` | Application fullscreen |
| Double-click on capture | Toggle game-fullscreen (capture covers the whole screen) |

### Dialogs & widgets

| Key | Function |
|---|---|
| `Tab` / arrows | Move focus between dialog buttons |
| `Enter` | Run the focused dialog button |
| `Esc` | Close overlays and prompts (settings, tag editor, ROM editor, patches, custom config) |
| Arrows on a focused slider | Nudge the value (`Shift` = ×10 step) |

Text fields capture their own keys while focused — no shortcuts fire while typing.

## Built-in emulation cores

These cores run inside AES and need no other emulator. Xbox 360, PlayStation 3 and
Switch games run in an external emulator that AES downloads and starts for you.

| Section | Core | What it needs |
|---|---|---|
| GameCube | AruanGCX | Raw ISO or GCM discs and DOL executables. Convert NKit and compressed images to ISO first. |
| PS2 | AruanPS2 | Use **Folder** to open `Emulators\PS2\AruanPS2\bios`. Select a 4 MiB `.BIN` or `.ROM0` BIOS from the list or with **Browse**. Keep matching companion files alongside it. **Clear** restores **Auto**. With firmware, Auto uses the BIOS startup and disc logo sequence before switching to the native disc loader. The logo runs at native resolution to avoid edge artifacts. Gameplay resumes at the selected scale. An explicit BIOS selection keeps firmware in control and can stop at the disc check. **Built-in startup** skips the animation. **System** follows your OS language with English as the fallback. A manual language choice takes effect at the next launch. The screen menu supports 1x to 8x GPU rendering. Auto and built-in startup share an 8 MiB PS2 memory card in slot 1. In-game saves persist in `AruanPS2\saves\slot1.ps2` independently of save states. Text files in `AruanPS2\Patches` add cheats or higher frame rates: right-click a game and choose **Patches**, or use the menu of the running game. The folder holds a guide to the format and the patch that comes with AES: Rayman 2: Revolution (USA) at 60 FPS. Change it there, or delete the file to get the original back. PCSX2 remains selectable separately. |
| Xbox | AruanBox | Your own Flash BIOS, MCPX ROM, EEPROM and hard disk image, selected on the Xbox handler card. Discs start on Windows x64 with **Windows Hypervisor Platform** enabled. |
| PSX | AruanPSX | Nothing — it boots with **AES-PSX**, our own built-in BIOS (AruanBX), written from public hardware documentation with no Sony code. BIOS dumps (`scph*.bin`) dropped in `Emulators\PSX\AruanPSX\bios` appear in the BIOS selector on the AruanPSX row |
| CPS1-3 | AruanCPSX | Nothing — CPS-1, CPS-2 and CPS-3 sets run as-is |
| Arcade | AruanArcade and AruanModelX | Add compatible Capcom, Sega, SSV, Neo Geo MVS or Namco System 12 sets. Select adds a credit. The GPU screen menu for System 12 includes internal resolution and texture filtering. The screen menu offers a Smooth Edges filter and shaders. AruanArcade reports a native error when it cannot run a set. |
| NES | AruanNEX | Nothing |
| SNES | AruanNEX | Nothing for most games; see coprocessor firmware below |
| N64 | AruanNEX | Nothing — the console's boot ROM is not needed. Saves (EEPROM, SRAM, FlashRAM, Controller Pak) live in `Emulators\N64\AruanNEX\saves`; save files from another emulator that sit next to the ROM under the same name (`.eep`/`.eeprom`, `.sra`/`.ram`, `.fla`, `.mpk`/`.pak`) are imported on the first launch |
| 3DS | AruanNEX | Decrypted games (`.3ds`/`.cci`, `.cxi`, `.cia`, `.3dsx`) — no system files, firmware or console keys. Saves live in `Emulators\3DS\AruanNEX\saves` |
| GBA | AruanNEX | Nothing — no BIOS dump is needed. Saves (SRAM, Flash, EEPROM) live in `Emulators\GBA\AruanNEX\saves` and are detected automatically; a `.sav` file next to the ROM under the same name is imported on the first launch. The cartridge clock (e.g. Pokémon Ruby / Sapphire) follows your PC's local time |
| GENESIS | AruanGEN | Nothing — Mega Drive / Genesis cartridges (`.md`, `.gen`, `.bin`, `.smd`, plain or zipped) run as-is. Battery saves (SRAM, EEPROM) live in `Emulators\GENESIS\AruanGEN\saves`; a `.srm` (or `.sav`) file next to the ROM under the same name is imported on the first launch. 32X games belong in the Sega 32X section. This core does not open SG-1000 games or `.7z` archives. |
| SEGACD | AruanGEN | Open a `.chd`, `.cue` or `.iso` in the Sega CD section. Keep track files beside their cue sheet. No BIOS dump is required. Backup RAM is stored in `Emulators\SEGACD\AruanGEN\saves` as `.brm` files. |
| DC (arcade) | AruanGEN | Add supported NAOMI and Atomiswave `.zip` sets to Dreamcast. AES detects the board. Use Select to insert a credit and the left stick or D-pad to move. |
| DC | AruanGEN | Open a `.gdi` with its track files or a DiscJuggler `.cdi`. Convert `.chd`, `.cue` or `.iso` images to `.gdi` first. The built-in boot option needs no BIOS. See [Dreamcast settings](#dreamcast-settings) for the optional console BIOS and VMU saves. |
| 32X | AruanGEN | Nothing — 32X cartridges (`.32x`, `.bin` with a 32X header, plain or zipped) boot with AruanGEN's own start-up code; no BIOS is needed. Optionally, Sega's three boot ROMs (`32X_G_BIOS.BIN`, `32X_M_BIOS.BIN`, `32X_S_BIOS.BIN`, any case) dropped in `Emulators\32X\AruanGEN\bios` make **Real BIOS** available in the BIOS selector on the AruanGEN row (Built-in stays the default; if the files go missing the built-in start-up is used). Battery saves live in `Emulators\32X\AruanGEN\saves`; a `.srm` (or `.sav`) file next to the ROM under the same name is imported on the first launch. `.7z` archives are unsupported. |
| SATURN | AruanGEN | Nothing — discs boot with AruanGEN's own start-up code, no BIOS needed (region-free). Discs as `.cue` (BIN / ISO data, BIN / WAV / MP3 / FLAC audio tracks), `.ccd` + `.img`, `.mds` + `.mdf`, plain `.iso` / `.bin`, or packed in `.7z` / `.zip` (extracted once to a temp folder); `.rar` and `.chd` are unsupported. Optionally, a 512 KiB boot ROM (`saturn_bios.bin`, `sega_101.bin` or `mpr-17933.bin`, any case) dropped in `Emulators\SATURN\AruanGEN\bios` makes **Real BIOS** available in the BIOS selector on the AruanGEN row (untested; Built-in stays the default). Backup RAM is saved per game in `Emulators\SATURN\AruanGEN\saves` (`<product number>.bkr`). Drawn on the graphics card at up to 4x (software renderer as the fallback). Some games may still fail to boot. |

**SNES coprocessor firmware.** A few SNES cartridge chips contain a program ROM of their own.
AruanNEX does not ship those images; dump them from your own cartridges and copy them into
`Emulators\SNES\AruanNEX\firmware` (under the app data folder) — AES loads every file in that
folder and hands it to the core. Expected file names:

| File | Chip | Games (examples) |
|---|---|---|
| `dsp1b.rom` | DSP-1 / 1A / 1B | Pilotwings, Super Mario Kart (also run without it, through a built-in fallback) |
| `dsp2.rom` | DSP-2 | Dungeon Master |
| `dsp3.rom` | DSP-3 | SD Gundam GX |
| `dsp4.rom` | DSP-4 | Top Gear 3000 |
| `st010.rom` | ST010 | F1 ROC II |
| `st011.rom` | ST011 | Hayazashi Nidan Morita Shougi |
| `cx4.rom` | Cx4 | Mega Man X2, Mega Man X3 |

Cartridge dumps that already carry the firmware appended after the game data work without a
separate file. SuperFX, SA-1, S-DD1, SPC7110, OBC1 and S-RTC games need no firmware.

In-game keys for the built-in cores: `F5` save state, `F7` load state, `F6` next slot,
`F9` debug dump (written to `%TEMP%`), `Ctrl+R` reset (NES / SNES / N64 / GBA / Genesis / 32X /
Saturn / Dreamcast).

In any **Emulation** section, right-click the game picture and choose a **Shader**.
Once the shader is active, right-click again and turn on **Compare Shader**.
Drag the diamond to reveal the original picture on the left and the shader on the right.
Double-click to center the divider. Uncheck **Compare Shader** to return to the full
shader view. The border follows **Color tint** and uses the AES accent at the default tint.

GBA controls: `X` / `Z` (or the gamepad's East / South buttons) = A / B, `Q` / `W` = L / R,
`Enter` / `Backspace` = Start / Select, arrow keys or the d-pad to move.

Genesis and 32X controls: `A` / `Z` / `X` (or the gamepad's West / South / East buttons) = A / B / C,
`Q` / `S` / `W` (or the left shoulder / North / right shoulder buttons) = X / Y / Z,
`Enter` = Start, `Backspace` (or the gamepad's Select / Back) = Mode, arrow keys or the d-pad to
move. A 6-button pad is plugged in by default; right-click the game → **Controller** switches to a
3-button pad for the few early games that misread the extra buttons, and **Region** runs the game
as an NTSC-U, NTSC-J or PAL console (Auto follows the cartridge header). Both choices are kept per
game.

Saturn controls: `A` / `Z` / `X` (or the gamepad's West / South / East buttons) = A / B / C,
`Q` / `S` / `W` (or the left shoulder / North / right shoulder buttons) = X / Y / Z, `E` / `R` (or
the gamepad's second shoulder buttons) = L / R, `Enter` = Start, arrow keys or the d-pad to move.
Right-click the game → **Internal Resolution** (Auto, 1x-4x; also in the Rendering panel).

Dreamcast controls: `Z` / `X` / `A` / `S` (or the gamepad's South / East / West / North
buttons) = A / B / X / Y, `Q` / `W` (or either left / right shoulder button) = the left / right
trigger, `Enter` = Start; the arrow keys move both the d-pad and the analog stick, the gamepad's
d-pad is the d-pad and its left stick the analog stick. Right-click the game → **Internal
Resolution** (Auto, 1x-4x; also in the Rendering panel) sets how sharp the graphics card draws;
Auto picks the highest scale the load allows. For a game on several discs, right-click → **Disc**
puts another disc of the set in the drive (the discs are found next to the running one by their
names); a game that quits to the console's menu restarts from its disc, and what games store in
the console's settings memory is kept between sessions.

N64 controls: the arrow keys or the gamepad's left stick move the analog stick; `Z` / `A` = A / B,
`E` (or the left trigger) = Z, `Q` / `W` = L / R, `Enter` = Start, `I` `J` `K` `L` or the right
stick = the C buttons (`X` / `S` and the gamepad's East / North buttons are C-down / C-left), and
the gamepad's d-pad is the D-pad.

N64 picture options (right-click the game): **Internal Resolution** draws a sharper copy of every
frame for the screen while the game's own framebuffer stays at native resolution, so effects that
read it back keep working. The copy is drawn on your graphics card, so higher scales cost little;
without a usable graphics card the CPU draws it. **Auto** (the default) picks the highest scale
(up to 4x) that keeps the game at full speed on your PC and steps down when a scene gets heavy;
1x–4x fix the scale; **VI Filters** off drops the console's anti-alias/de-dither blur for a
crisper image.

N64 accessories (right-click the game → **Accessory**, saved per game; the section default is in
the Rendering panel): **Auto** plugs in the Rumble Pak, or the Controller Pak when the game saves
to one (no save chip on the cartridge, or your Controller Pak already holds saves);
**Controller Pak**, **Rumble Pak** and **None** pick one. The Rumble Pak vibrates your gamepad
(on/off and strength in the Rendering panel; Xbox-style pads on Windows). Controller Pak saves
are kept when you switch. Some games only look for a pak at start-up or in their options menu —
reset the game after switching if it doesn't notice.

3DS controls: the arrow keys or the gamepad's d-pad = D-pad, the left stick = circle pad;
`X` / `Z` / `S` / `A` (or the gamepad's East / South / North / West buttons) = A / B / X / Y,
`Q` / `W` = L / R, `Enter` / `Backspace` = Start / Select. The mouse is the stylus: hold the left
button on the touch screen (a double click there is a tap for the game, not fullscreen).

Right-click the running game and choose **Screen Layout**. Top / Bottom, Large + Small Screen,
Single Screen, Side by Side and **Swap Screens** work across the 3DS section.

In AruanNEX, choose **Subtle Overlay** to fill the viewport with the main screen. The other screen
appears in a rounded inset at the bottom right, initially at 18% width and 35% opacity. Click the
right stick (**R3**) to enlarge the inset and raise its opacity. Click again to restore it.
Reopen **Screen Layout** to adjust the size, opacity and corner or toggle enlargement with the mouse.
AES remembers the resting layout across games.

**Internal Resolution** offers Auto (the default) and fixed scales from 1x to 8x. Auto raises the
scale up to 8x when frames finish on time and lowers it under sustained load.
The 3DS draws on your graphics card. The
shaders it needs are compiled in the background and remembered per game
(`Emulators\3DS\AruanNEX\gpu_cache`), so a game doesn't stutter on effects it has shown before.
The first start of a game after a graphics-driver update can take a few seconds longer while
they're prepared.

### GameCube settings

AruanGCX runs the GameCube, Wii and Wii U sections. Right-click the game to change **Internal Resolution** or **GameCube Filters**.
Auto adjusts GPU resolution to the current load. Software rendering runs at native resolution.

Use WASD for the main stick, IJKL for the C-stick and arrows for the D-pad. Z, X, C and V
press A, B, X and Y respectively. Enter presses Start, R presses Z, and Q and E press L
and R fully. Hold T or the left bumper for a partial R press. Hold Tab to fast-forward.
Ctrl+R reboots. Memory cards are unavailable. F5 saves, F6 cycles through nine slots and
F7 restores. F9 writes diagnostics under `%TEMP%\aes_gcn_dumps`.

### Dreamcast settings

**Built-in** is the default. To enable **Real BIOS**, put your own `dc_boot.bin` (2 MiB)
and `dc_flash.bin` (128 KiB) in `Emulators\DC\AruanGEN\bios`, then select it on the
AruanGEN row. AES writes settings to a copy of the flash file in the saves folder.
Choose the system language next to the BIOS selector and relaunch the game to apply it.

The VMU in port A is stored in `Emulators\DC\AruanGEN\saves` under the game's product
number. Use the **Disc** menu to change discs during play. Discs with the same product
number share the same VMU.

## About AES

AES stands for **Aruan's Entertainment Software**. I originally called it **@ES** in a small
emulation community. AES Oxide is my Rust and [egui](https://github.com/emilk/egui) port of
[AES_Lacrima](https://github.com/aruantec/AES_Lacrima), a personal research project I built
with Avalonia UI.

## Build

For local builds, clone [AES_PS4](https://github.com/aruantec/AES_PS4) to
`../AruanPS4` (including `system-avc` and `native`),
[AES_XBOX](https://github.com/aruantec/AES_XBOX) to `../AruanBox`,
[AES_DOS](https://github.com/aruantec/AES_DOS) to `../AruanDOS` and
[AES_Companion](https://github.com/aruantec/AES_Companion) to `../AESCompanion`.
Cargo embeds the phone server and its web interface in AES.
GitHub Actions resolves each repository's `main` branch and pins those revisions
in the runner's lockfile. All PS4 crates use the same revision.
AruanPS4 runs the PlayStation 4 section.

Cargo fetches the other embedded cores from their GitHub repositories at the
revisions recorded in `Cargo.lock`. A fresh checkout needs network access
for the initial fetch and Git read access to the private `aruantec/AES_GI`
repository. Sign in with your Git credential manager before building.
The compiled app needs no GitHub credentials or source checkouts.

```powershell
cargo test --release --locked
cargo build --release --locked
```

- Binary: `target/release/AES-Oxide.exe`

App data (settings, metadata/cover caches, stream cache) lives under
`%LOCALAPPDATA%\AES_Oxide`.

### GitHub Actions

The Build and Release workflows use the `AES_GI_READ_TOKEN` Actions secret
in `AES_Oxide`. Create a fine-grained GitHub token for `aruantec/AES_GI`
only, with read-only **Contents** permission. Set the secret before pushing
and replace it before the token expires. Only the dependency fetch step
receives it. Builds skip fork pull requests and Dependabot runs because
they lack the secret. Shared caches contain only public Cargo registry data.

## Testing

Run `cargo test-ui` for interface edits. It uses Cargo's incremental test build and
runs the mapping, controls, layout and settings checks without starting emulators.
The first run still compiles dependencies. For a single module, use a filter such
as `cargo test --locked emulation::mapping::` and check that it matched tests.

Run `cargo test --release --locked` for core, renderer or cross-cutting changes.
If GPU tests stall when run together, append `-- --test-threads=1` to run them
sequentially. Both CI workflows run the full release suite.

## Disclaimer

This software is a personal research project made for **research and learning purposes
only**. It is not intended for production use or any commercial purpose.

This software is provided **"as is"**, without warranty of any kind, express or implied,
including but not limited to the warranties of merchantability, fitness for a particular
purpose and noninfringement. In no event shall the author be liable for any claim, damages
or other liability — whether in an action of contract, tort or otherwise — arising from,
out of or in connection with the software or the use or other dealings in the software.

**You, the user, are solely responsible for how you use this software** and for any
consequences of that use, including any damage caused directly or indirectly by the
software, and for ensuring your use complies with the laws and terms of service applicable
to you.
