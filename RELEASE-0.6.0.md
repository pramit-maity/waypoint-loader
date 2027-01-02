## Network loader 0.6.0

The session cookie store now exposes script-visible cookies separately from HTTP headers. Document writes respect host boundaries and protect HTTP-only cookies.

**Matched versions** · [Waypoint 0.7.0 · Rustium 0.6.0](https://github.com/pramit-maity/waypoint-browser/tree/0.7.0/COMPONENTS.json)

### Install

- **Windows x64** · [Download the per-user installer](https://github.com/pramit-maity/waypoint-loader/releases/download/0.6.0/waypoint-loader-0.6.0-Setup-x64.exe). Close the previous version first. Open the installed shortcut or run `webload.exe --help` from the installation folder in a terminal. Remove it in Settings → Apps → Installed apps.
- **Debian / Ubuntu amd64** · [Download the Debian package](https://github.com/pramit-maity/waypoint-loader/releases/download/0.6.0/waypoint-loader-0.6.0-amd64.deb), run `sudo apt install ./waypoint-loader-0.6.0-amd64.deb` in the download folder, then run `webload --help`.
- **Portable** · Extract the Windows ZIP or Linux tar.xz and keep the files together. The [source ZIP](https://github.com/pramit-maity/waypoint-loader/releases/download/0.6.0/waypoint-loader-0.6.0-source.zip) and SHA256SUMS.txt are attached below.

### Limits

The loader fetches bytes. Script execution, visual rendering and media playback belong to other components.

Development preview for public test data. The Windows binaries are unsigned. Avoid private accounts and sensitive data. Review the [source and license](https://github.com/pramit-maity/waypoint-loader/tree/0.6.0) before using or distributing the code.
