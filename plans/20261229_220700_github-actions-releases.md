# GitHub Actions builds and releases

A version tag builds the Windows and Linux packages on GitHub and publishes both in one release. The last four releases stay online.

## Decisions

The user set 1 to 5. The other answers are defaults chosen without asking, and can be changed.

| # | Question | Answer |
|---:|---|---|
| 1 | Windows build | `make win` in an MSYS2 shell. The result is a 7-Zip self-extracting archive |
| 2 | Linux build | `make deb` |
| 3 | File names | `<name>[-<tag>]~git<YYYYMMDD>.<commit>[.dirty]` for both `.deb` and `.exe`, from one script |
| 4 | Downloads | GitHub releases. The last four are kept |
| 5 | Version | 0.2.0. Its tag starts the first release |
| 6 | What starts a release? | A pushed tag `v*`. Every edit is its own pushed commit, so a release for each push would replace all four within minutes |
| 7 | What does a push to `main` do? | Builds and checks both packages without a release, so that a broken build is found before the tag |
| 8 | One system fails to build | No release. A release always has both packages, so four releases are four builds of each |
| 9 | What happens to the tags of old releases? | They stay. Only the release and its files are deleted |
| 10 | Tag and `Cargo.toml` differ | The build fails |
| 11 | The NSIS installer that `make win` built until now | Kept as `make win-installer`, with the same file name rule. It is not published |
| 12 | Which 7-Zip? | The official one. MSYS2's package has only the console module, which does not ask for a folder |
| 13 | Which Linux? | Built on Ubuntu 24.04, because a program does not start on a system with an older C library than the build system |
| 14 | Signing | None. No certificate is available |

GitHub replaces `~` in the names of release files with `.`. The release shows the exact name as the label of each file.

## TODO

- [x] R01 Save this plan
- [ ] R02 One script names `.deb` and `.exe` files, with tests
- [ ] R03 `make win` builds the self-extracting archive
- [ ] R04 Workflow for builds and releases
- [ ] R05 Guide for downloads and `make win`
- [ ] R06 Version 0.2.0 is released with both files
