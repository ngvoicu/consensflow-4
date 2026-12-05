; ConsensFlow 4 Windows Single-File Portable Launcher (.exe)
; Self-extracts the runtime payload once into %LOCALAPPDATA%\ConsensFlow4\portable\<version>-<rev>\
; (instant startup on subsequent runs via .unpacked sentinel) and launches cf-desktop.exe.
;
; Built on windows-latest via:
;   makensis /DVERSION=4.0.0-alpha.1 /DREV_SHORT=abc1234 /DSTAGE_DIR=... /DOUT_FILE=... /DICON_FILE=... scripts/windows-portable.nsi

Unicode true
SilentInstall silent
SetCompressor /SOLID lzma
RequestExecutionLevel user
AutoCloseWindow true

!ifndef VERSION
  !error "VERSION must be defined (/DVERSION=...)"
!endif
!ifndef REV_SHORT
  !error "REV_SHORT must be defined (/DREV_SHORT=...)"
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

Name "ConsensFlow 4 Portable ${VERSION}"
OutFile "${OUT_FILE}"
Icon "${ICON_FILE}"

Section "Portable"
  StrCpy $0 "$LOCALAPPDATA\ConsensFlow4\portable\${VERSION}-${REV_SHORT}"

  ; Skip extraction when this exact version+revision is already unpacked intact.
  IfFileExists "$0\.unpacked" launch extract

extract:
  CreateDirectory "$0"
  SetOutPath "$0"
  File "${STAGE_DIR}\cf-desktop.exe"
  File "${STAGE_DIR}\cf-host.exe"
  File "${STAGE_DIR}\cf4.exe"
  File "${STAGE_DIR}\WebView2Loader.dll"
  File "${STAGE_DIR}\conpty.dll"
  File "${STAGE_DIR}\OpenConsole.exe"
  File "${STAGE_DIR}\OpenConsole-LICENSE.txt"
  File "${STAGE_DIR}\RELEASE-INFO.json"

  FileOpen $1 "$0\.unpacked" w
  FileWrite $1 "${VERSION}-${REV_SHORT}$\r$\n"
  FileClose $1

launch:
  ; Allow headless CI smoke verification of the self-extracting portable exe without GUI launch.
  ReadEnvStr $2 "CF4_PORTABLE_EXTRACT_ONLY"
  StrCmp $2 "1" done 0

  SetOutPath "$0"
  Exec '"$0\cf-desktop.exe"'

done:
SectionEnd
