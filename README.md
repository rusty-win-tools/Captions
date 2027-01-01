<p align="center"><img src="docs/images/banner.svg" width="100%" alt="Rusty Captions: Caption and translate live audio locally"></p>
<h1 align="center"><img src="docs/images/icon.svg" width="40" height="40" align="middle" alt=""> Rusty Captions</h1>
<p align="center">
  <a href="https://github.com/rusty-win-tools/Captions/actions/workflows/windows.yml"><img src="https://github.com/rusty-win-tools/Captions/actions/workflows/windows.yml/badge.svg?branch=main" alt="Windows CI and release"></a>
  <a href="https://github.com/rusty-win-tools/Captions/actions/workflows/security.yml"><img src="https://github.com/rusty-win-tools/Captions/actions/workflows/security.yml/badge.svg?branch=main" alt="Repository security"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>
<p align="center"><a href="#windows-downloads">Install</a> &middot; <a href="#start-and-stop-listening">Start and stop listening</a> &middot; <a href="#shortcuts">Shortcuts</a> &middot; <a href="#privacy">Privacy</a> &middot; <a href="#build">Build</a> &middot; <a href="https://github.com/rusty-win-tools/Captions/blob/main/docs/images/icon.ico?raw=true">Windows icon</a></p>

Rusty Captions turns speech from a selected microphone or Windows playback device into live captions on your PC. Read them in the main window or float a resizable caption window over another app. Use an installed Windows desktop speech recognizer, or supply a local whisper.cpp CLI and model for additional languages and English translation.

## Windows downloads

Choose the download that matches **Settings > System > About > System type**. No GitHub account is required.

| Your PC | Installer | Portable |
| --- | --- | --- |
| Intel or AMD (x64) | [Install x64](https://github.com/rusty-win-tools/Captions/releases/latest/download/Captions-windows-x64.msi) | [x64 ZIP](https://github.com/rusty-win-tools/Captions/releases/latest/download/Captions-windows-x64.zip) |
| Windows on Arm (ARM64) | [Install ARM64](https://github.com/rusty-win-tools/Captions/releases/latest/download/Captions-windows-arm64.msi) | [ARM64 ZIP](https://github.com/rusty-win-tools/Captions/releases/latest/download/Captions-windows-arm64.zip) |

- **Installer:** Close the app before updating. Run the MSI, then open **Rusty Captions** from Start. It installs for your account only. Uninstall in **Settings > Apps** without removing your data or portable copies.
- **Portable:** Extract the **entire ZIP** into a new folder and run `Captions.exe`. Keep `rusty-captions-engine.exe`, the runtime, resources and subfolders together.

Both formats contain the WinUI 3 app, its local Rust engine, .NET and the Windows App SDK.
`Captions.exe` alone is not a portable copy. To check the download in PowerShell, run
`Get-FileHash .\Captions-windows-x64.msi -Algorithm SHA256`, replacing the filename with your MSI or ZIP.
Compare the hash with the entry in [SHA256SUMS.txt](https://github.com/rusty-win-tools/Captions/releases/latest/download/SHA256SUMS.txt) from the same release.

## Start and stop listening

1. Open `Captions.exe`. On **Live**, choose **Microphone** or **System output**, then pick the specific active device. The **Default** label identifies the Windows default at refresh time; Captions does not switch devices mid-session.
2. Open **Speech settings** and select the spoken language. **Windows speech** lists installed Microsoft desktop dictation engines, not every Windows display language. Return to **Live**.
3. Get permission from anyone who may be heard. Press **Start**. The input status, timer, peak meter and speech indicator show what is happening. Loopback hears the entire mix sent to the selected output, including alerts and calls.
4. Press **Stop** to close the input and finish processing queued speech. **Cancel pending** discards unfinished blocks, not completed captions. Changing device or engine requires stopping first.

Recognition runs in short blocks. A pause normally ends a block; continuous speech is divided at the configured maximum. On **Speech**, adjust the pause, threshold and maximum block length. A more negative threshold admits quieter voices. Short blocks reduce delay but can interrupt words. Italic Windows results are provisional.

## Float and style captions

Choose **Float captions** on Live. Move or resize the window with its title bar and borders. Use **Pin** to keep it above other windows, **A− / A+** for text size and **Stop** to end input. Closing just this window hides the view; it does **not** stop listening.

**Appearance** controls text size, weight, recent phrase count, timestamps, high-contrast color combinations and pinning. **Save display & detection** remembers those choices locally. **Restore defaults** changes the current settings; save again to keep them. Device, model and program choices are session-only.

## Use whisper.cpp and translate

On **Speech**, select **whisper.cpp**. Choose a trusted Windows `whisper-cli.exe` and a compatible local `ggml-*.bin` model. Use the executable itself, not a script or shortcut. Keep the CLI's required DLLs alongside it. Choose the spoken language or automatic detection. For short utterances, setting the language explicitly is more reliable.

Select **Translate speech to English** to use whisper.cpp's native `-tr` mode instead of transcription. Use a multilingual, non-turbo model, not an English-only `.en` model. The CLI must support JSON output (`-oj`) with segment offsets. The program and model are optional, not bundled or fetched by Captions. Windows speech transcribes but does not translate.

## Search, copy and export

**History** contains completed phrases from this run. Search across them, select a row for its full text and start/end times, copy one phrase, or **Copy matches**. **Copy latest** is also available on Live.

After stopping, choose TXT, SRT or WebVTT and **Export all**. Search does not restrict exports. TXT and copied matches can include elapsed times. SRT and VTT always include millisecond timings. Exports use UTF-8 and require a new local filename; existing files are never replaced.

Times start at zero and later sessions append without including the time stopped. Export and **Clear** between unrelated recordings. Clearing requires confirmation and resets the clock. The app asks before discarding unexported history on close.

## Shortcuts

| Shortcut | Action |
| --- | --- |
| Ctrl+Space | Start from Live with a selected source, or stop input |
| Ctrl+L | Show or hide the floating window |
| Esc in the floating window | Hide it without stopping input |
| Ctrl+Shift+C | Copy the latest completed phrase |
| Ctrl+F | Search history |
| Ctrl+E | Export all using the selected format when stopped |
| Ctrl+B / F1 | Toggle navigation / open Help & privacy |

Shortcuts are local to the app, not global hotkeys.

## Privacy

Opening Captions lists endpoints and recognizers; it does not start an audio stream. There is no background service, startup recording, network transcription or model downloader. Windows recognition uses finite in-memory PCM streams. Captions does not save a recording or automatically persist history.

The optional CLI runs with your privileges and receives temporary speech WAVs. Its working folders under `%LOCALAPPDATA%\Rusty\Captions.WinUI` contain WAV, JSON and diagnostic files during processing and are removed on normal completion or cancellation. A crash or locked file can leave a `speech-` folder behind. Review and remove leftovers only after closing the app. Use only software and models you trust; third-party behavior is outside Captions' control.

The same directory contains appearance preferences and a session lock. Copied text may be retained by Windows clipboard history or sync. Exports remain wherever you save them.

## Limitations

Use Windows 10 or 11 on x64 or ARM64 with an active shared-mode PCM or floating-point audio endpoint. Device and language availability vary. Protected playback can be silent; loopback cannot isolate one app or capture sound routed elsewhere. Some scripts depend on installed Windows fonts and complex text shaping may be limited.

Block boundaries and recognition timings are approximate. Accuracy depends on signal quality, language and model. whisper.cpp starts a process per block and may lag on slower hardware. A bounded queue stops capture with an error if processing falls behind. Sessions stop at 12 hours; export and clear history at 20,000 phrases. Review automated captions before relying on them.

## Troubleshooting

- **No device or no signal:** reconnect the device, check Windows microphone privacy or output routing, then use **Refresh devices** and select it again. Close applications using exclusive audio mode.
- **No language or no words:** check for an installed desktop speech recognizer, then **Refresh languages**. Match the language to the speaker, lower the threshold for quiet speech or choose whisper.cpp.
- **Queue full or delayed captions:** use a smaller compatible model, longer blocks or Windows speech. Reduce background noise if too many empty blocks appear.
- **CLI error:** verify the executable architecture, nearby DLLs, model compatibility and JSON output support. Use local files and check available disk space.
- **Export refused:** choose a new filename with the selected extension in a writable local folder.

## App updates

**App updates > Check for updates** compares this copy with the latest stable release on GitHub.
Turn on **Check automatically** for daily checks while the app is open and an in-app notice for each new version.
Checks are optional and off by default. They request only this app's public release address, never upload
your files or install anything. Check preferences and results are saved locally.

## Worksets and offline guide

Open **Worksets** from the sidebar or press **Ctrl+Alt+J**. Search page names,
saved worksets and the built-in guide. Press Enter to open the first matching page.
Choose **Build**, add pages in the order you use them, rearrange the steps and
save a named workset. Reopen it under **Saved** and choose a step to go there.
Press **Ctrl+Alt+J** again to pick up at the next step. A step changes the view;
it never automatically runs a command. Up to 24 worksets are stored locally in
`worksets.txt` alongside appearance settings.

## WinUI 3 and local builds

The Windows downloads use WinUI 3 and a local Rust engine. Settings and
Worksets live in `%LOCALAPPDATA%\Rusty\Captions.WinUI`, separate from the classic app.

For a framework-dependent build, use the .NET 10 SDK, Windows App Runtime 2, stable Rust
for MSVC, Visual C++ tools and the Windows SDK:

```powershell
dotnet build .\winui\RustyCaptions.csproj -c Release -r win-x64 -p:Platform=x64
cargo test --locked --release --manifest-path .\winui\engine\Cargo.toml
```

Open `Captions.exe` in the build output. Keep `rusty-captions-engine.exe` and
the other output files beside it. Press **Ctrl+Alt+J** for Worksets and help.

For a self-contained build, run `.\release.ps1` from the repository root.
It checks the Rust engine, publishes the WinUI project and verifies the ZIP
under `dist`. The root Cargo project also contains the classic interface.
GitHub Actions builds x64 and ARM64, checks the installers against the ZIPs,
and publishes both formats and checksums only for the PR merge at the tip of `main`.

## Build

Use stable Rust with the MSVC toolchain, Visual Studio C++ build tools and the Windows SDK resource compiler. Install the corresponding Rust target and MSVC libraries for each architecture. The UI is included under `ui`; neither a speech model nor whisper.cpp is needed to compile.

```powershell
cargo fmt --all
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
.\release.ps1 -Architecture x64
.\release.ps1 -Architecture arm64
```

The Rust engine targets native MSVC with the static CRT. Unit tests use synthetic packets and in-memory speech, not live devices. The English dictation integration check requires a US English desktop voice and recognizer.

### Build the Windows installer

From the repository root in PowerShell 7.3 or later, with the .NET 10 SDK:

```powershell
.\release.ps1 -Architecture x64
.\installer\build.ps1 -Architecture x64
```

Use `arm64` in both commands for Windows on Arm. The installer script restores WiX 5.0.2
in a temporary folder and checks every installed file against the ZIP before writing
the MSI to `dist`.
