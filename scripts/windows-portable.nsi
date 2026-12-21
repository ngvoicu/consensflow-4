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
!ifndef VI_VERSION
  !define VI_VERSION "4.0.0.0"
!endif

Name "ConsensFlow 4 Portable ${VERSION}"
OutFile "${OUT_FILE}"
Icon "${ICON_FILE}"

VIProductVersion "${VI_VERSION}"
VIFileVersion "${VI_VERSION}"
VIAddVersionKey /LANG=1033 "ProductName" "ConsensFlow 4"
VIAddVersionKey /LANG=1033 "ProductVersion" "${VERSION}"
VIAddVersionKey /LANG=1033 "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=1033 "CompanyName" "Gabriel Voicu"
VIAddVersionKey /LANG=1033 "LegalCopyright" "Copyright (c) 2026 Gabriel Voicu (MIT)"
VIAddVersionKey /LANG=1033 "FileDescription" "ConsensFlow 4 Portable Launcher"
VIAddVersionKey /LANG=1033 "OriginalFilename" "ConsensFlow4-${VERSION}-x64-portable.exe"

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
  File "${STAGE_DIR}\agent-desktop.exe"
  File "${STAGE_DIR}\agent-desktop.manifest.json"
  File "${STAGE_DIR}\THIRD_PARTY_NOTICES.md"
  File "${STAGE_DIR}\WebView2Loader.dll"
  File "${STAGE_DIR}\conpty.dll"
  File "${STAGE_DIR}\OpenConsole.exe"
  File "${STAGE_DIR}\OpenConsole-LICENSE.txt"
  File "${STAGE_DIR}\RELEASE-INFO.json"

  FileOpen $1 "$0\.unpacked" w
  FileWrite $1 "${VERSION}-${REV_SHORT}$\r$\n"
  FileClose $1

launch:
  ; Allow headless CI smoke verification of the self-extracting portable exe without GUI launch
  ; (it still prunes, so the smoke test covers that too).
  ReadEnvStr $2 "CF4_PORTABLE_EXTRACT_ONLY"
  StrCmp $2 "1" prune 0

  ; Tells cf-desktop which single-file launcher started it (install_kind.rs: PORTABLE_EXE_VAR),
  ; through the environment it inherits from this process.
  StrCpy $3 "$EXEPATH"
  System::Call 'kernel32::SetEnvironmentVariableW(w "CF4_PORTABLE_EXE", w r3) i .r4'
  SetOutPath "$0"
  Exec '"$0\cf-desktop.exe"'

prune:
  ; After the launch, so the window is not kept waiting; nothing here can stop it.
  Call PruneStale
SectionEnd

; Removes earlier <version>-<rev> folders under portable\ that nothing uses any more. Only folders
; holding a .unpacked sentinel (ours) are touched, never this one. A folder is first renamed to
; <name>.pruning: Windows refuses that while any file in it is open or any process runs in it, so
; a running copy is left alone. Errors only skip a folder.
Function PruneStale
  StrCpy $5 "$LOCALAPPDATA\ConsensFlow4\portable"
  ClearErrors
  FindFirst $6 $7 "$5\*"
  IfErrors finish

entry:
  StrCmp $7 "" close
  StrCmp $7 "." next
  StrCmp $7 ".." next
  ; StrCmp is case-insensitive.
  StrCmp $7 "${VERSION}-${REV_SHORT}" next
  IfFileExists "$5\$7\.unpacked" 0 next
  ; A folder renamed by an earlier run whose removal did not finish.
  StrCpy $8 $7 "" -8
  StrCmp $8 ".pruning" remove
  ClearErrors
  Rename "$5\$7" "$5\$7.pruning"
  IfErrors next
  StrCpy $7 "$7.pruning"

remove:
  RMDir /r "$5\$7"
  ; Left over (a file was taken meanwhile): mark it ours again, for the next run.
  IfFileExists "$5\$7\*.*" 0 next
  ClearErrors
  FileOpen $8 "$5\$7\.unpacked" w
  IfErrors next
  FileWrite $8 "pruning$\r$\n"
  FileClose $8

next:
  ClearErrors
  FindNext $6 $7
  IfErrors close
  Goto entry

close:
  FindClose $6

finish:
  ClearErrors
FunctionEnd
