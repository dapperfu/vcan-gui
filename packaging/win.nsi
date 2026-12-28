; Purpose: Install every vcan program with one self-extracting file.
; Rationale: The target is the folder of the e200 toolchain, so vcan is added beside other tools.
; Constraints: The uninstaller names each file that it removes. Neither part may delete a folder that holds anything else.
; Constraints: Built by packaging/win.sh, which defines VERSION, BIN_DIR, ROOT and OUT.
; Reference: plans/20261227_210151_windows-installer.md
;
; Silent install: setup.exe /S [/D=C:\some\folder]

Unicode true
SetCompressor /SOLID lzma
ManifestDPIAware true
!include LogicLib.nsh
!include MUI2.nsh

!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\vcan-rs"
!define SHORTCUT "$SMPROGRAMS\Virtual CAN Manager.lnk"

Name "vcan-rs ${VERSION}"
OutFile "${OUT}"
InstallDir "C:\e200-toolchain"
; Folders below C:\ are writable without elevation by default.
RequestExecutionLevel user

VIProductVersion "${VERSION}.0"
VIAddVersionKey ProductName "vcan-rs"
VIAddVersionKey ProductVersion "${VERSION}"
VIAddVersionKey FileVersion "${VERSION}"
VIAddVersionKey FileDescription "vcan-rs installer"
VIAddVersionKey LegalCopyright "MIT OR Apache-2.0"

!define MUI_FINISHPAGE_RUN "$INSTDIR\bin\vcan-gui.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Start Virtual CAN Manager"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

; packaging/win.sh fails when a program of applications/ is missing here.
!macro EachProgram ACTION FOLDER
  !insertmacro ${ACTION} "${FOLDER}" "vcan-gateway.exe"
  !insertmacro ${ACTION} "${FOLDER}" "vcan-gui.exe"
  !insertmacro ${ACTION} "${FOLDER}" "vcanctl.exe"
  !insertmacro ${ACTION} "${FOLDER}" "vcand.exe"
  !insertmacro ${ACTION} "${FOLDER}" "vcantest.exe"
!macroend

; Purpose: Leave everything as it is while a program is in use.
; Rationale: Windows locks running programs. Without this check, an upgrade would replace only some of them.
; Constraints: The user stops them, because that disconnects CAN tools.
; Reference: plans/20261227_210151_windows-installer.md
!macro RequireFree FOLDER FILE
  ${Do}
    ${IfNot} ${FileExists} "${FOLDER}\${FILE}"
      ${ExitDo}
    ${EndIf}
    ClearErrors
    FileOpen $1 "${FOLDER}\${FILE}" a
    ${IfNot} ${Errors}
      FileClose $1
      ${ExitDo}
    ${EndIf}
    ${If} ${Cmd} `MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "${FILE} is running, or cannot be written.$\r$\n$\r$\nThe broker and the gateway keep running after the window closes. To stop them, exit Virtual CAN Manager from its tray icon, then run:$\r$\n$\r$\n${FOLDER}\vcan-gateway.exe stop$\r$\n${FOLDER}\vcanctl.exe down$\r$\n$\r$\nThis disconnects every CAN tool that uses them. Then choose Retry." /SD IDCANCEL IDCANCEL`
      SetErrorLevel 2
      Abort "${FOLDER}\${FILE} is in use. Nothing was changed."
    ${EndIf}
  ${Loop}
!macroend

!macro Pack FOLDER FILE
  File "${FOLDER}\${FILE}"
!macroend

!macro Remove FOLDER FILE
  Delete "${FOLDER}\${FILE}"
!macroend

Section "Install"
  !insertmacro EachProgram RequireFree "$INSTDIR\bin"
  ClearErrors
  SetOutPath "$INSTDIR\bin"
  !insertmacro EachProgram Pack "${BIN_DIR}"
  SetOutPath "$INSTDIR\share\vcan-rs"
  File "${ROOT}\README.md"
  File "${ROOT}\LICENSE-APACHE"
  File "${ROOT}\LICENSE-MIT"
  ; README.md shows the screenshots by relative path.
  SetOutPath "$INSTDIR\share\vcan-rs\docs"
  File "${ROOT}\docs\index.html"
  SetOutPath "$INSTDIR\share\vcan-rs\docs\screenshots"
  File "${ROOT}\docs\screenshots\dashboard.png"
  File "${ROOT}\docs\screenshots\add-virtual-interface.png"
  File "${ROOT}\docs\screenshots\can-tools.png"
  File "${ROOT}\docs\screenshots\loopback-test.png"
  WriteUninstaller "$INSTDIR\share\vcan-rs\uninstall.exe"
  ${If} ${Errors}
    SetErrorLevel 2
    Abort "Could not write to $INSTDIR. Check the permissions of the folder and try again."
  ${EndIf}

  SetOutPath "$INSTDIR\bin"
  CreateShortcut "${SHORTCUT}" "$INSTDIR\bin\vcan-gui.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "vcan-rs"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\bin\vcan-gui.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\share\vcan-rs\uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\share\vcan-rs\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
SectionEnd

Section "Uninstall"
  ; The uninstaller is in share\vcan-rs. Go up to the install folder.
  GetFullPathName $0 "$INSTDIR\..\.."
  !insertmacro EachProgram RequireFree "$0\bin"
  SetOutPath "$TEMP"
  !insertmacro EachProgram Remove "$0\bin"
  Delete "$0\share\vcan-rs\README.md"
  Delete "$0\share\vcan-rs\LICENSE-APACHE"
  Delete "$0\share\vcan-rs\LICENSE-MIT"
  Delete "$0\share\vcan-rs\docs\screenshots\dashboard.png"
  Delete "$0\share\vcan-rs\docs\screenshots\add-virtual-interface.png"
  Delete "$0\share\vcan-rs\docs\screenshots\can-tools.png"
  Delete "$0\share\vcan-rs\docs\screenshots\loopback-test.png"
  Delete "$0\share\vcan-rs\docs\index.html"
  Delete "$0\share\vcan-rs\uninstall.exe"
  ; RMDir without /r removes a folder only when it is empty.
  RMDir "$0\share\vcan-rs\docs\screenshots"
  RMDir "$0\share\vcan-rs\docs"
  RMDir "$0\share\vcan-rs"
  RMDir "$0\share"
  RMDir "$0\bin"
  RMDir "$0"
  Delete "${SHORTCUT}"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
SectionEnd
