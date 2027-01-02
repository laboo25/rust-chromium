; Aurora Browser — Free & Open-Source NSIS Windows Setup Installer
; Installs aurora-browser.exe together with every required Chromium/CEF runtime
; DLL, resource pack, locale, extension, Start Menu shortcut, optional Desktop
; shortcut, and clean Add/Remove Programs uninstaller. Per-user install requires
; no Administrator/UAC elevation.

Unicode True

!ifndef APP_VERSION
  !define APP_VERSION "0.16.14"
!endif
!ifndef APP_VI_VERSION
  !define APP_VI_VERSION "0.16.14.0"
!endif
!ifndef SOURCE_DIR
  !define SOURCE_DIR "..\dist\portable"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "..\aurora-browser-setup-windows-x64-v${APP_VERSION}.exe"
!endif
!ifndef ICON_FILE
  !define ICON_FILE "..\assets\aurora.ico"
!endif

!define APP_NAME "Aurora Browser"
!define APP_PUBLISHER "Aurora Browser Contributors"
!define APP_EXE "aurora-browser.exe"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\AuroraBrowser"

Name "${APP_NAME} v${APP_VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\AuroraBrowser"
InstallDirRegKey HKCU "${UNINSTALL_KEY}" "InstallLocation"
RequestExecutionLevel user
SetCompressor /SOLID lzma
ShowInstDetails show
ShowUninstDetails show

VIProductVersion "${APP_VI_VERSION}"
VIAddVersionKey "ProductName" "${APP_NAME}"
VIAddVersionKey "CompanyName" "${APP_PUBLISHER}"
VIAddVersionKey "FileDescription" "${APP_NAME} Windows Setup Installer"
VIAddVersionKey "FileVersion" "${APP_VERSION}"
VIAddVersionKey "ProductVersion" "${APP_VERSION}"
VIAddVersionKey "LegalCopyright" "Apache-2.0 — ${APP_PUBLISHER}"

!include "MUI2.nsh"
!include "FileFunc.nsh"

!define MUI_ABORTWARNING
!define MUI_ICON "${ICON_FILE}"
!define MUI_UNICON "${ICON_FILE}"
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "Launch ${APP_NAME}"
!define MUI_FINISHPAGE_SHOWREADME ""
!define MUI_FINISHPAGE_SHOWREADME_NOTCHECKED
!define MUI_FINISHPAGE_SHOWREADME_TEXT "Create a Desktop shortcut"
!define MUI_FINISHPAGE_SHOWREADME_FUNCTION CreateDesktopShortcut

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

Function CreateDesktopShortcut
  CreateShortcut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
FunctionEnd

!macro EnsureFileUnlocked TARGET_NAME TAG
  ClearErrors
  Delete "$INSTDIR\${TARGET_NAME}.old"
  Delete "$INSTDIR\${TARGET_NAME}.*.old"
  ClearErrors
  IfFileExists "$INSTDIR\${TARGET_NAME}" 0 eu_done_${TAG}
  SetFileAttributes "$INSTDIR\${TARGET_NAME}" NORMAL
  StrCpy $R1 0

  eu_loop_${TAG}:
    ClearErrors
    FileOpen $R0 "$INSTDIR\${TARGET_NAME}" a
    IfErrors 0 eu_unlocked_${TAG}
    IntOp $R1 $R1 + 1
    IntCmp $R1 15 eu_rename_${TAG} eu_check3_${TAG} eu_rename_${TAG}

  eu_check3_${TAG}:
    IntCmp $R1 3 eu_rekill_${TAG} eu_sleep_${TAG} eu_check8_${TAG}

  eu_check8_${TAG}:
    IntCmp $R1 8 eu_rekill_${TAG} eu_sleep_${TAG} eu_sleep_${TAG}

  eu_rekill_${TAG}:
    nsExec::Exec '"$SYSDIR\taskkill.exe" /F /T /IM "${APP_EXE}"'
    Pop $0

  eu_sleep_${TAG}:
    Sleep 300
    Goto eu_loop_${TAG}

  eu_unlocked_${TAG}:
    FileClose $R0
    Goto eu_done_${TAG}

  eu_rename_${TAG}:
    ; Fallback: if a lingering handle or antivirus scanner still locks the file,
    ; rename it aside in the same folder so the new binary writes cleanly.
    StrCpy $R2 "$INSTDIR\${TARGET_NAME}.$HWNDPARENT.old"
    ClearErrors
    Rename "$INSTDIR\${TARGET_NAME}" "$R2"
    IfErrors eu_done_${TAG} 0
    Delete /REBOOTOK "$R2"

  eu_done_${TAG}:
    ClearErrors
!macroend

!macro StopAuroraProcesses PREFIX
  DetailPrint "Closing any running ${APP_NAME} processes..."
  ; Force-kill main browser process and all Chromium/CEF child subprocesses (/T).
  nsExec::Exec '"$SYSDIR\taskkill.exe" /F /T /IM "${APP_EXE}"'
  Pop $0
  Sleep 150

  !insertmacro EnsureFileUnlocked "${APP_EXE}" "${PREFIX}_exe"
  !insertmacro EnsureFileUnlocked "libcef.dll" "${PREFIX}_libcef"
  !insertmacro EnsureFileUnlocked "chrome_elf.dll" "${PREFIX}_elf"
  !insertmacro EnsureFileUnlocked "libEGL.dll" "${PREFIX}_egl"
  !insertmacro EnsureFileUnlocked "libGLESv2.dll" "${PREFIX}_gles"
!macroend

Section "${APP_NAME} (Required)" SecMain
  SectionIn RO

  !insertmacro StopAuroraProcesses "inst"

  SetOutPath "$INSTDIR"
  SetOverwrite on
  File /r "${SOURCE_DIR}\*.*"

  ; Create uninstaller and Start Menu shortcuts.
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortcut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
  CreateShortcut "$SMPROGRAMS\${APP_NAME}\Uninstall ${APP_NAME}.lnk" "$INSTDIR\Uninstall.exe" "" "$INSTDIR\Uninstall.exe" 0

  ; Register in Windows Settings -> Apps / Control Panel (per-user, no admin required).
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "${APP_PUBLISHER}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1

  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" "$0"
SectionEnd

Section "Uninstall"
  !insertmacro StopAuroraProcesses "un"

  Delete "$DESKTOP\${APP_NAME}.lnk"
  Delete "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk"
  Delete "$SMPROGRAMS\${APP_NAME}\Uninstall ${APP_NAME}.lnk"
  RMDir "$SMPROGRAMS\${APP_NAME}"

  RMDir /r "$INSTDIR"
  RMDir /REBOOTOK "$INSTDIR"

  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  DeleteRegValue HKCU "Software\RegisteredApplications" "AuroraBrowser"
  DeleteRegKey HKCU "Software\Clients\StartMenuInternet\AuroraBrowser"
  DeleteRegKey HKCU "Software\Classes\AuroraHTML"
  DeleteRegKey HKCU "Software\Classes\AuroraPDF"
SectionEnd
