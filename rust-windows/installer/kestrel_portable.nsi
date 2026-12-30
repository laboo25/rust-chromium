; Kestrel Browser — Free & Open-Source Single-File Portable EXE Bundle (NSIS 3)
; Packages kestrel-browser.exe + all Chromium/CEF 131 runtime DLLs/resources into
; ONE standalone executable. Writes zero Registry keys, zero Start Menu entries,
; and zero Add/Remove Programs entries. User data stays beside the portable EXE
; in KestrelBrowserData\ whenever the folder is writable (USB / portable folder).

Unicode True
RequestExecutionLevel user
AutoCloseWindow true
ShowInstDetails nevershow
XPStyle on

!include "FileFunc.nsh"

!ifndef APP_VERSION
  !define APP_VERSION "0.8.1"
!endif
!ifndef APP_VI_VERSION
  !define APP_VI_VERSION "0.8.1.0"
!endif
!ifndef SOURCE_DIR
  !define SOURCE_DIR "..\dist\portable"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "..\kestrel-browser-portable-windows-x64-v${APP_VERSION}.exe"
!endif
!ifndef ICON_FILE
  !define ICON_FILE "..\assets\kestrel.ico"
!endif

!define APP_NAME "Kestrel Browser Portable"
!define APP_PUBLISHER "Kestrel Browser Contributors"

Name "${APP_NAME} v${APP_VERSION}"
Caption "${APP_NAME} v${APP_VERSION}"
OutFile "${OUT_FILE}"
Icon "${ICON_FILE}"
BrandingText "Kestrel Browser Portable v${APP_VERSION}"
SetCompressor zlib
SetOverwrite on

VIProductVersion "${APP_VI_VERSION}"
VIAddVersionKey "ProductName" "${APP_NAME}"
VIAddVersionKey "CompanyName" "${APP_PUBLISHER}"
VIAddVersionKey "FileDescription" "${APP_NAME} (Single-File Portable Bundle v${APP_VERSION})"
VIAddVersionKey "FileVersion" "${APP_VERSION}"
VIAddVersionKey "ProductVersion" "${APP_VERSION}"
VIAddVersionKey "LegalCopyright" "Apache-2.0 License"

Var RuntimeDir
Var DataDir
Var VersionMarker
Var ExtraParams
Var ProbeFile

Function .onInit
  StrCpy $RuntimeDir "$TEMP\KestrelBrowserPortable-v${APP_VERSION}"
  StrCpy $VersionMarker "$RuntimeDir\.kestrel-portable-version"

  ; Prefer storing user data beside the portable EXE when that folder is writable.
  StrCpy $DataDir "$EXEDIR\KestrelBrowserData"
  StrCpy $ProbeFile "$EXEDIR\.kestrel_write_probe_$HWNDPARENT.tmp"
  ClearErrors
  FileOpen $0 "$ProbeFile" w
  IfErrors use_temp_data
    FileClose $0
    Delete "$ProbeFile"
    Goto data_dir_ready
  use_temp_data:
    StrCpy $DataDir "$TEMP\KestrelBrowserPortable-data"
  data_dir_ready:
FunctionEnd

Section "PortableLaunch"
  SetDetailsPrint textonly
  DetailPrint "Starting ${APP_NAME} v${APP_VERSION}..."

  ; Check whether this exact version is already unpacked for instant repeat launches.
  ClearErrors
  FileOpen $0 "$VersionMarker" r
  IfErrors extract_runtime
  FileRead $0 $1
  FileClose $0
  StrCmp $1 "${APP_VERSION}" 0 extract_runtime
  IfFileExists "$RuntimeDir\kestrel-browser.exe" 0 extract_runtime
  IfFileExists "$RuntimeDir\libcef.dll" launch_app extract_runtime

  extract_runtime:
    DetailPrint "Unpacking portable runtime (${APP_VERSION})..."
    CreateDirectory "$RuntimeDir"
    SetOutPath "$RuntimeDir"
    File /r "${SOURCE_DIR}\*.*"

    ; Ensure portable mode marker exists inside the runtime directory.
    FileOpen $0 "$RuntimeDir\portable.flag" w
    FileWrite $0 "portable=1"
    FileClose $0

    FileOpen $0 "$VersionMarker" w
    FileWrite $0 "${APP_VERSION}"
    FileClose $0

  launch_app:
    CreateDirectory "$DataDir"
    ${GetParameters} $ExtraParams
    SetOutPath "$RuntimeDir"
    Exec '"$RuntimeDir\kestrel-browser.exe" --portable "--data-dir=$DataDir" $ExtraParams'
SectionEnd
