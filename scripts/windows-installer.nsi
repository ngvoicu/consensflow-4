; ConsensFlow 4 Windows Per-User NSIS Setup Installer
; Built on windows-latest via:
;   makensis /DVERSION=4.0.0-alpha.1 /DSTAGE_DIR=... /DOUT_FILE=... /DICON_FILE=... scripts/windows-installer.nsi

Unicode true
SetCompressor /SOLID lzma

!include "MUI2.nsh"
!include "FileFunc.nsh"

!ifndef VERSION
  !error "VERSION must be defined (/DVERSION=...)"
!endif
!ifndef STAGE_DIR
  !error "STAGE_DIR must be defined (/DSTAGE_DIR=...)"
!endif
!ifndef OUT_FILE
  !error "OUT_FILE must be defined (/DOUT_FILE=...)"
!endif
!ifndef ICON_FILE
  !define ICON_FILE "..\apps\desktop\icons\icon.ico"
!endif

Name "ConsensFlow 4 ${VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\ConsensFlow 4"
InstallDirRegKey HKCU "Software\ConsensFlow4" "InstallDir"
RequestExecutionLevel user

!define MUI_ICON "${ICON_FILE}"
!define MUI_UNICON "${ICON_FILE}"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\cf-desktop.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Launch ConsensFlow 4"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

Section "ConsensFlow 4" SecMain
  ; Gracefully stop any running host/window from an earlier install before replacing binaries.
  IfFileExists "$INSTDIR\cf4.exe" 0 +2
    nsExec::ExecToLog '"$INSTDIR\cf4.exe" host stop'
  nsExec::ExecToLog 'taskkill /IM cf-desktop.exe /F'
  Sleep 500

  SetOutPath "$INSTDIR"
  File "${STAGE_DIR}\cf-desktop.exe"
  File "${STAGE_DIR}\cf-host.exe"
  File "${STAGE_DIR}\cf4.exe"
  File "${STAGE_DIR}\WebView2Loader.dll"
  File "${STAGE_DIR}\conpty.dll"
  File "${STAGE_DIR}\OpenConsole.exe"
  File "${STAGE_DIR}\OpenConsole-LICENSE.txt"
  File "${STAGE_DIR}\RELEASE-INFO.json"

  WriteUninstaller "$INSTDIR\Uninstall.exe"
  WriteRegStr HKCU "Software\ConsensFlow4" "InstallDir" "$INSTDIR"

  ; Start Menu and Desktop shortcuts
  CreateDirectory "$SMPROGRAMS\ConsensFlow 4"
  CreateShortcut "$SMPROGRAMS\ConsensFlow 4\ConsensFlow 4.lnk" "$INSTDIR\cf-desktop.exe" "" "$INSTDIR\cf-desktop.exe" 0
  CreateShortcut "$SMPROGRAMS\ConsensFlow 4\Uninstall ConsensFlow 4.lnk" "$INSTDIR\Uninstall.exe"
  CreateShortcut "$DESKTOP\ConsensFlow 4.lnk" "$INSTDIR\cf-desktop.exe" "" "$INSTDIR\cf-desktop.exe" 0

  ; Add/Remove Programs metadata (per-user HKCU)
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ConsensFlow4" "DisplayName" "ConsensFlow 4"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ConsensFlow4" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ConsensFlow4" "Publisher" "ngvoicu"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ConsensFlow4" "DisplayIcon" "$INSTDIR\cf-desktop.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ConsensFlow4" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ConsensFlow4" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ConsensFlow4" "EstimatedSize" "$0"
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ConsensFlow4" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ConsensFlow4" "NoRepair" 1
SectionEnd

Section "Uninstall"
  IfFileExists "$INSTDIR\cf4.exe" 0 +2
    nsExec::ExecToLog '"$INSTDIR\cf4.exe" host stop'
  nsExec::ExecToLog 'taskkill /IM cf-desktop.exe /F'
  Sleep 500

  Delete "$DESKTOP\ConsensFlow 4.lnk"
  Delete "$SMPROGRAMS\ConsensFlow 4\ConsensFlow 4.lnk"
  Delete "$SMPROGRAMS\ConsensFlow 4\Uninstall ConsensFlow 4.lnk"
  RMDir "$SMPROGRAMS\ConsensFlow 4"

  Delete "$INSTDIR\cf-desktop.exe"
  Delete "$INSTDIR\cf-host.exe"
  Delete "$INSTDIR\cf4.exe"
  Delete "$INSTDIR\WebView2Loader.dll"
  Delete "$INSTDIR\conpty.dll"
  Delete "$INSTDIR\OpenConsole.exe"
  Delete "$INSTDIR\OpenConsole-LICENSE.txt"
  Delete "$INSTDIR\RELEASE-INFO.json"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"

  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ConsensFlow4"
  DeleteRegKey HKCU "Software\ConsensFlow4"
SectionEnd
