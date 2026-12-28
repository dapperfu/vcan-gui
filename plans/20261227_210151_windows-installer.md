# Windows installer

`make win` builds one self-extracting installer that puts vcan into `C:\e200-toolchain`, beside the compiler, the emulator and the XCP tools.

## Decisions

The user set 1 and 2. The other answers follow the installer of `xcp-tools-rs`, which installs into the same folder, unless a reason is given.

| # | Question | Answer |
|---:|---|---|
| 1 | Command | `make win` |
| 2 | Default folder | `C:\e200-toolchain`. It can be changed in the installer or with `/D=` |
| 3 | Installer tool | NSIS, from MSYS2 |
| 4 | Where do files go? | Programs in `bin`, guide, licences and uninstaller in `share\vcan-rs` |
| 5 | The folder already holds other tools | Files are added. The uninstaller names every file it removes, and removes folders only when empty |
| 6 | Administrator rights | Not needed |
| 7 | PC without the Visual C++ runtime, or with an old one in `bin` | The runtime is linked into the programs |
| 8 | vcan runs during an upgrade or removal | The installer changes nothing until the programs are stopped, and says how. It does not stop them, because that disconnects CAN tools and could reach a broker that runs from another folder |
| 9 | Search path | Not changed |
| 10 | User settings in `%APPDATA%\vcan-rs` | Kept on upgrade and removal |
| 11 | Drivers (WinUSB with Zadig, usbip-win2) | Not included. They are third-party, need administrator rights, and vcan runs without them on virtual interfaces. The guide links to them |
| 12 | Unattended use | `/S`. The exit code is 2 when the programs are in use or the folder cannot be written |
| 13 | File name | `build/win/vcan-rs-<tag>_<date><time>[+dirty]-setup.exe`. Without a tag, the version |
| 14 | Signing | None. No certificate is available |

## TODO

- [x] W01 Save this plan
- [x] W02 `make win` builds the installer
- [x] W03 Test install, upgrade while running, and removal beside other files
- [x] W04 Guide for the installer
