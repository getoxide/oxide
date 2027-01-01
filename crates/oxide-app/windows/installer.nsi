; Adapted from the Tauri 2 NSIS installer template used by Oxide 1.0.x.
; Copyright 2019-2024 Tauri Programme within The Commons Conservancy
; SPDX-License-Identifier: Apache-2.0 OR MIT

Unicode true
RequestExecutionLevel user
SetCompressor /SOLID lzma

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"
!include "x64.nsh"

!ifndef PRODUCTNAME
  !define PRODUCTNAME "Oxide"
!endif
!ifndef MANUFACTURER
  !define MANUFACTURER "Oxide"
!endif
!ifndef MAINBINARYNAME
  !define MAINBINARYNAME "oxide-app.exe"
!endif
!ifndef VERSION
  !define VERSION "0.0.0"
!endif
!ifndef VI_VERSION
  !define VI_VERSION "0.0.0.0"
!endif
!ifndef OUTFILE
  !define OUTFILE "Oxide-setup.exe"
!endif
!ifndef BINARYPATH
  !define BINARYPATH "..\..\target\release\oxide-app.exe"
!endif
!ifndef ICONPATH
  !define ICONPATH "..\icons\icon.ico"
!endif

!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${PRODUCTNAME}"
!define MANUF_KEY "Software\${MANUFACTURER}\${PRODUCTNAME}"

Name "${PRODUCTNAME}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\${PRODUCTNAME}"
InstallDirRegKey HKCU "${MANUF_KEY}" ""
ShowInstDetails nevershow
ShowUninstDetails nevershow

VIProductVersion "${VI_VERSION}"
VIAddVersionKey "ProductName" "${PRODUCTNAME}"
VIAddVersionKey "CompanyName" "${MANUFACTURER}"
VIAddVersionKey "FileDescription" "${PRODUCTNAME} Installer"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "Oxide"

!define MUI_ICON "${ICONPATH}"
!define MUI_UNICON "${ICONPATH}"

Var PassiveMode
Var UpdateMode
Var RestartAfterUpdate
Var RestartArgs
Var NoShortcuts

!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
!insertmacro MUI_PAGE_WELCOME
!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

Function SkipIfPassive
  ${If} $PassiveMode == 1
  ${OrIf} $UpdateMode == 1
    Abort
  ${EndIf}
FunctionEnd

Function .onInit
  StrCpy $PassiveMode 0
  StrCpy $UpdateMode 0
  StrCpy $RestartAfterUpdate 0
  StrCpy $RestartArgs ""
  StrCpy $NoShortcuts 0

  ${GetParameters} $R0

  ClearErrors
  ${GetOptions} $R0 "/P" $R1
  ${IfNot} ${Errors}
    StrCpy $PassiveMode 1
    SetAutoClose true
  ${EndIf}

  ClearErrors
  ${GetOptions} $R0 "/UPDATE" $R1
  ${IfNot} ${Errors}
    StrCpy $UpdateMode 1
    SetAutoClose true
  ${EndIf}

  ClearErrors
  ${GetOptions} $R0 "/R" $R1
  ${IfNot} ${Errors}
    StrCpy $RestartAfterUpdate 1
  ${EndIf}

  ClearErrors
  ${GetOptions} $R0 "/ARGS=" $RestartArgs
  ${If} ${Errors}
    StrCpy $RestartArgs ""
  ${EndIf}

  ClearErrors
  ${GetOptions} $R0 "/NS" $R1
  ${IfNot} ${Errors}
    StrCpy $NoShortcuts 1
  ${EndIf}

  IfSilent 0 +2
    StrCpy $PassiveMode 1

  ReadRegStr $R2 HKCU "${MANUF_KEY}" ""
  ${If} $R2 != ""
    StrCpy $INSTDIR $R2
  ${EndIf}
FunctionEnd

Section "Install"
  nsis_tauri_utils::FindProcess "${MAINBINARYNAME}"
  Pop $R0
  ${If} $R0 == 0
    ${If} $PassiveMode == 1
    ${OrIf} $UpdateMode == 1
    ${OrIf} ${Silent}
      ; Wait in a bounded poll loop (up to 5s) for the exiting process to close cleanly.
      StrCpy $R2 0
      ${DoWhile} $R0 == 0
        ${If} $R2 >= 25
          ${Break}
        ${EndIf}
        Sleep 200
        IntOp $R2 $R2 + 1
        nsis_tauri_utils::FindProcess "${MAINBINARYNAME}"
        Pop $R0
      ${Loop}
      ${If} $R0 == 0
        nsis_tauri_utils::KillProcess "${MAINBINARYNAME}"
        Pop $R1
        StrCpy $R2 0
        ${DoWhile} $R0 == 0
          ${If} $R2 >= 15
            ${Break}
          ${EndIf}
          Sleep 200
          IntOp $R2 $R2 + 1
          nsis_tauri_utils::FindProcess "${MAINBINARYNAME}"
          Pop $R0
        ${Loop}
      ${EndIf}
    ${Else}
      MessageBox MB_OKCANCEL|MB_ICONEXCLAMATION "${PRODUCTNAME} is currently running. Click OK to close it and continue installing." IDOK kill_running
      Abort
      kill_running:
      nsis_tauri_utils::KillProcess "${MAINBINARYNAME}"
      Pop $R1
      Sleep 500
    ${EndIf}
  ${EndIf}

  ; In update mode, replace in-place without running the previous uninstaller or recreating shortcuts.
  ${If} $UpdateMode == 0
    IfFileExists "$INSTDIR\uninstall.exe" 0 +2
      ExecWait '"$INSTDIR\uninstall.exe" /S _?=$INSTDIR'
  ${EndIf}

  SetOutPath "$INSTDIR"
  ; Try mode sets ${Errors} on a locked target instead of raising a blocking modal, so the
  ; retry loop below and the uninstaller write recover from transient locks under /P /UPDATE /R.
  SetOverwrite try
  ; Retry overwriting the binary while any exiting handle or scanner briefly holds a file lock.
  StrCpy $R2 0
  ${Do}
    ClearErrors
    File "/oname=${MAINBINARYNAME}" "${BINARYPATH}"
    ${IfNot} ${Errors}
      ${Break}
    ${EndIf}
    IntOp $R2 $R2 + 1
    ${If} $R2 >= 20
      Abort "Failed to replace ${MAINBINARYNAME}; file is still locked."
    ${EndIf}
    Sleep 250
  ${Loop}
  ; Retry writing the uninstaller the same way: a scanner or the exiting app can hold it briefly.
  StrCpy $R2 0
  ${Do}
    ClearErrors
    WriteUninstaller "$INSTDIR\uninstall.exe"
    ${IfNot} ${Errors}
      ${Break}
    ${EndIf}
    IntOp $R2 $R2 + 1
    ${If} $R2 >= 20
      Abort "Failed to write the uninstaller; file is still locked."
    ${EndIf}
    Sleep 250
  ${Loop}
  SetOverwrite on

  WriteRegStr HKCU "${MANUF_KEY}" "" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${PRODUCTNAME}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\${MAINBINARYNAME},0"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "${MANUFACTURER}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1

  ${If} $UpdateMode == 0
  ${AndIf} $NoShortcuts == 0
    CreateShortcut "$SMPROGRAMS\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}" "" "$INSTDIR\${MAINBINARYNAME}" 0
    CreateShortcut "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}" "" "$INSTDIR\${MAINBINARYNAME}" 0
  ${EndIf}
SectionEnd

Function .onInstSuccess
  ${If} $RestartAfterUpdate == 1
    ${If} $RestartArgs != ""
      Exec '"$INSTDIR\${MAINBINARYNAME}" $RestartArgs'
    ${Else}
      Exec '"$INSTDIR\${MAINBINARYNAME}"'
    ${EndIf}
  ${EndIf}
FunctionEnd

Section "Uninstall"
  nsis_tauri_utils::FindProcess "${MAINBINARYNAME}"
  Pop $R0
  ${If} $R0 == 0
    nsis_tauri_utils::KillProcess "${MAINBINARYNAME}"
    Pop $R1
    Sleep 500
  ${EndIf}

  Delete "$SMPROGRAMS\${PRODUCTNAME}.lnk"
  Delete "$DESKTOP\${PRODUCTNAME}.lnk"
  Delete "$INSTDIR\${MAINBINARYNAME}"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"

  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  DeleteRegKey HKCU "${MANUF_KEY}"
  DeleteRegKey /ifempty HKCU "Software\${MANUFACTURER}"
SectionEnd
