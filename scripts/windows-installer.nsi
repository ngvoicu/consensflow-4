; ConsensFlow 4 Windows Per-User NSIS Setup Installer
; Built on windows-latest via:
;   makensis /DVERSION=4.0.0-alpha.1 /DSTAGE_DIR=... /DOUT_FILE=... /DICON_FILE=... scripts/windows-installer.nsi
;
; Command line (besides NSIS's own /S and /D=<dir>, which must come last):
;   /KEEP_HOST  leave the running cf-host alone (a protocol-compatible in-app update: the host keeps
;               its agents' terminals, running from <cf_home>/runtime/<old-version>-<rev>/)
;   /RELAUNCH   start the installed cf-desktop.exe when the files are in place (silent mode too)
; e.g.  setup.exe /S /KEEP_HOST /RELAUNCH /D=C:\Users\me\Apps\ConsensFlow 4

Unicode true
SetCompressor /SOLID lzma

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"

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
!ifndef VI_VERSION
  !define VI_VERSION "4.0.0.0"
!endif

Name "ConsensFlow 4 ${VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\ConsensFlow 4"
InstallDirRegKey HKCU "Software\ConsensFlow4" "InstallDir"
RequestExecutionLevel user

Var KeepHost
Var Relaunch

!define MUI_ICON "${ICON_FILE}"
!define MUI_UNICON "${ICON_FILE}"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\cf-desktop.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Launch ConsensFlow 4"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
; With /RELAUNCH the window was already started: skip the page and its "Launch" box.
!define MUI_PAGE_CUSTOMFUNCTION_PRE FinishPagePre
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

VIProductVersion "${VI_VERSION}"
VIFileVersion "${VI_VERSION}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "ProductName" "ConsensFlow 4"
VIAddVersionKey /LANG=${LANG_ENGLISH} "ProductVersion" "${VERSION}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "CompanyName" "Gabriel Voicu"
VIAddVersionKey /LANG=${LANG_ENGLISH} "LegalCopyright" "Copyright (c) 2026 Gabriel Voicu (MIT)"
VIAddVersionKey /LANG=${LANG_ENGLISH} "FileDescription" "ConsensFlow 4 Setup Installer"
VIAddVersionKey /LANG=${LANG_ENGLISH} "OriginalFilename" "ConsensFlow4-${VERSION}-x64-setup.exe"

Function .onInit
  StrCpy $KeepHost 0
  StrCpy $Relaunch 0
  ; NSIS has already cut " /D=..." off the command line; GetOptions matches case-insensitively.
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/KEEP_HOST" $R1
  ${IfNot} ${Errors}
    StrCpy $KeepHost 1
  ${EndIf}
  ClearErrors
  ${GetOptions} $R0 "/RELAUNCH" $R1
  ${IfNot} ${Errors}
    StrCpy $Relaunch 1
  ${EndIf}
  ClearErrors
FunctionEnd

Function FinishPagePre
  ${If} $Relaunch == 1
    Abort
  ${EndIf}
FunctionEnd

; Shared by the installer and the uninstaller (UN is "" or "un.").
!macro CF4_FUNCTIONS UN

; Waits for, then ends, only the cf-desktop.exe that runs from "$INSTDIR\cf-desktop.exe": never a
; portable, Store or other folder's copy. The path reaches PowerShell in an environment variable and
; the script in a file, so no part of $INSTDIR is ever parsed as PowerShell.
Function ${UN}CF4CloseDesktop
  InitPluginsDir
  StrCpy $R9 "$PLUGINSDIR\cf4-close-desktop.ps1"
  ClearErrors
  FileOpen $R8 "$R9" w
  ${If} ${Errors}
    DetailPrint "Could not write $R9; files still in use are waited for below."
    Return
  ${EndIf}
  FileWrite $R8 `$$ErrorActionPreference = 'SilentlyContinue'$\r$\n`
  FileWrite $R8 `$$target = $$env:CF4_SETUP_TARGET_EXE$\r$\n`
  FileWrite $R8 `if ([string]::IsNullOrEmpty($$target)) { exit 0 }$\r$\n`
  FileWrite $R8 `function Norm([string]$$p) {$\r$\n`
  FileWrite $R8 `  if ([string]::IsNullOrEmpty($$p)) { return '' }$\r$\n`
  FileWrite $R8 `  $$p = $$p.Replace('/', '\')$\r$\n`
  FileWrite $R8 `  if ($$p.StartsWith('\\?\UNC\', [StringComparison]::OrdinalIgnoreCase)) { $$p = '\\' + $$p.Substring(8) }$\r$\n`
  FileWrite $R8 `  elseif ($$p.StartsWith('\\?\') -or $$p.StartsWith('\??\')) { $$p = $$p.Substring(4) }$\r$\n`
  FileWrite $R8 `  try { $$p = [IO.Path]::GetFullPath($$p) } catch { }$\r$\n`
  FileWrite $R8 `  return $$p.TrimEnd('\').ToLowerInvariant()$\r$\n`
  FileWrite $R8 `}$\r$\n`
  FileWrite $R8 `$$want = Norm $$target$\r$\n`
  FileWrite $R8 `function Find-Ids {$\r$\n`
  FileWrite $R8 `  $$ids = @()$\r$\n`
  FileWrite $R8 `  $$cim = $$null$\r$\n`
  FileWrite $R8 `  try { $$cim = @(Get-CimInstance -ClassName Win32_Process -Filter "Name='cf-desktop.exe'" -ErrorAction Stop) } catch { $$cim = $$null }$\r$\n`
  FileWrite $R8 `  if ($$null -ne $$cim) {$\r$\n`
  FileWrite $R8 `    foreach ($$p in $$cim) { if ((Norm ([string]$$p.ExecutablePath)) -eq $$want) { $$ids += [int]$$p.ProcessId } }$\r$\n`
  FileWrite $R8 `  } else {$\r$\n`
  FileWrite $R8 `    foreach ($$p in @(Get-Process -Name 'cf-desktop' -ErrorAction SilentlyContinue)) {$\r$\n`
  FileWrite $R8 `      $$path = ''$\r$\n`
  FileWrite $R8 `      try { $$path = [string]$$p.Path } catch { }$\r$\n`
  FileWrite $R8 `      if ((Norm $$path) -eq $$want) { $$ids += [int]$$p.Id }$\r$\n`
  FileWrite $R8 `    }$\r$\n`
  FileWrite $R8 `  }$\r$\n`
  FileWrite $R8 `  return $$ids$\r$\n`
  FileWrite $R8 `}$\r$\n`
  FileWrite $R8 `$$sw = [Diagnostics.Stopwatch]::StartNew()$\r$\n`
  FileWrite $R8 `$$asked = $$false$\r$\n`
  FileWrite $R8 `$$forced = $$false$\r$\n`
  FileWrite $R8 `while ($$true) {$\r$\n`
  FileWrite $R8 `  $$ids = @(Find-Ids)$\r$\n`
  FileWrite $R8 `  if ($$ids.Count -eq 0) { break }$\r$\n`
  FileWrite $R8 `  $$ms = $$sw.ElapsedMilliseconds$\r$\n`
  FileWrite $R8 `  if ($$ms -ge 8000) { Write-Output ('cf-desktop.exe still runs from the install folder: ' + ($$ids -join ', ')); exit 1 }$\r$\n`
  FileWrite $R8 `  if ((-not $$asked) -and $$ms -ge 1000) {$\r$\n`
  FileWrite $R8 `    $$asked = $$true$\r$\n`
  FileWrite $R8 `    Write-Output ('Asking cf-desktop.exe to close: ' + ($$ids -join ', '))$\r$\n`
  FileWrite $R8 `    foreach ($$id in $$ids) { try { $$null = (Get-Process -Id $$id -ErrorAction Stop).CloseMainWindow() } catch { } }$\r$\n`
  FileWrite $R8 `  }$\r$\n`
  FileWrite $R8 `  if ((-not $$forced) -and $$ms -ge 5000) {$\r$\n`
  FileWrite $R8 `    $$forced = $$true$\r$\n`
  FileWrite $R8 `    Write-Output ('Ending cf-desktop.exe: ' + ($$ids -join ', '))$\r$\n`
  FileWrite $R8 `    foreach ($$id in $$ids) { try { Stop-Process -Id $$id -Force -ErrorAction Stop } catch { } }$\r$\n`
  FileWrite $R8 `  }$\r$\n`
  FileWrite $R8 `  Start-Sleep -Milliseconds 200$\r$\n`
  FileWrite $R8 `}$\r$\n`
  FileWrite $R8 `while ((Test-Path -LiteralPath $$target) -and $$sw.ElapsedMilliseconds -lt 10000) {$\r$\n`
  FileWrite $R8 `  try { $$fs = [IO.File]::Open($$target, 'Open', 'ReadWrite', 'None'); $$fs.Close(); break } catch { Start-Sleep -Milliseconds 200 }$\r$\n`
  FileWrite $R8 `}$\r$\n`
  FileWrite $R8 `exit 0$\r$\n`
  FileClose $R8

  ; 64-bit PowerShell from this 32-bit installer when there is one; never one found on PATH.
  StrCpy $R7 "$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe"
  ${IfNot} ${FileExists} "$R7"
    StrCpy $R7 "$SYSDIR\WindowsPowerShell\v1.0\powershell.exe"
  ${EndIf}
  StrCpy $R6 "$INSTDIR\cf-desktop.exe"
  System::Call 'kernel32::SetEnvironmentVariableW(w "CF4_SETUP_TARGET_EXE", w R6) i .R5'
  System::Call 'kernel32::SetEnvironmentVariableW(w "CF4_SETUP_PS1", w R9) i .R5'
  nsExec::ExecToLog /TIMEOUT=30000 '"$R7" -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "& ([scriptblock]::Create((Get-Content -Raw -LiteralPath $$env:CF4_SETUP_PS1)))"'
  Pop $R5
  ${If} $R5 != 0
    DetailPrint "Closing cf-desktop.exe ended with: $R5"
  ${EndIf}
  ; Leave nothing of ours in the environment a relaunched window inherits.
  System::Call 'kernel32::SetEnvironmentVariableW(w "CF4_SETUP_TARGET_EXE", p 0) i .R5'
  System::Call 'kernel32::SetEnvironmentVariableW(w "CF4_SETUP_PS1", p 0) i .R5'
  Delete "$R9"
FunctionEnd

; Asks the host to stop, then waits up to ~10 s (50 x 200 ms) for its named pipe to close, so its
; terminals are torn down before files are replaced. The probe is "host stop" again: it connects
; to a host of any protocol (as "project list" would not) and is harmless to repeat. 0 = it
; answered, 1 = connected but no answer (ending); anything else = nothing on the pipe.
Function ${UN}CF4StopHost
  ${IfNot} ${FileExists} "$INSTDIR\cf4.exe"
    Return
  ${EndIf}
  nsExec::ExecToLog /TIMEOUT=15000 '"$INSTDIR\cf4.exe" host stop'
  Pop $R9
  ${If} $R9 != 0
  ${AndIf} $R9 != 1
    Return
  ${EndIf}
  StrCpy $R8 0
  ${Do}
    Sleep 200
    nsExec::Exec /TIMEOUT=5000 '"$INSTDIR\cf4.exe" host stop'
    Pop $R9
    ${If} $R9 != 0
    ${AndIf} $R9 != 1
      DetailPrint "The host's pipe has closed."
      Return
    ${EndIf}
    IntOp $R8 $R8 + 1
  ${LoopUntil} $R8 >= 50
  DetailPrint "The host still answers after 10 s; going on."
FunctionEnd

; $R9 = path in; $R8 = 1 when the file exists and cannot be opened for writing (a running exe or
; a loaded DLL), else 0. Opening in append mode writes nothing.
Function ${UN}CF4FileLocked
  StrCpy $R8 0
  ${If} ${FileExists} "$R9"
    ClearErrors
    FileOpen $R7 "$R9" a
    ${If} ${Errors}
      StrCpy $R8 1
    ${Else}
      FileClose $R7
    ${EndIf}
  ${EndIf}
FunctionEnd

; Waits up to ~8 s (40 x 200 ms) until no file this installer replaces is in use.
; $R5 = how many are still in use when it returns.
Function ${UN}CF4WaitUnlocked
  StrCpy $R4 0
  ${Do}
    StrCpy $R5 0
    !insertmacro CF4_COUNT_LOCKED "${UN}" "cf-desktop.exe"
    !insertmacro CF4_COUNT_LOCKED "${UN}" "cf-host.exe"
    !insertmacro CF4_COUNT_LOCKED "${UN}" "cf4.exe"
    !insertmacro CF4_COUNT_LOCKED "${UN}" "agent-desktop.exe"
    !insertmacro CF4_COUNT_LOCKED "${UN}" "WebView2Loader.dll"
    !insertmacro CF4_COUNT_LOCKED "${UN}" "conpty.dll"
    !insertmacro CF4_COUNT_LOCKED "${UN}" "OpenConsole.exe"
    ${If} $R5 == 0
      Return
    ${EndIf}
    Sleep 200
    IntOp $R4 $R4 + 1
  ${LoopUntil} $R4 >= 40
  DetailPrint "$R5 file(s) in $INSTDIR are still in use."
FunctionEnd

!macroend

!macro CF4_COUNT_LOCKED UN NAME
  StrCpy $R9 "$INSTDIR\${NAME}"
  Call ${UN}CF4FileLocked
  IntOp $R5 $R5 + $R8
!macroend

; A file still in use after the wait (say a cf-host.exe or conpty.dll some other process runs out of
; the install folder, which /KEEP_HOST must not end) is renamed aside: Windows lets a running
; image be renamed, so the new copy can be written while the old process keeps its file.
!macro CF4_SET_ASIDE_IF_LOCKED NAME
  StrCpy $R9 "$INSTDIR\${NAME}"
  Call CF4FileLocked
  ${If} $R8 == 1
    Delete "$INSTDIR\${NAME}.old"
    ClearErrors
    Rename "$INSTDIR\${NAME}" "$INSTDIR\${NAME}.old"
    ${If} ${Errors}
      DetailPrint "${NAME} is in use and could not be set aside."
    ${Else}
      DetailPrint "${NAME} was in use; set aside as ${NAME}.old."
    ${EndIf}
  ${EndIf}
!macroend

!macro CF4_DELETE_SET_ASIDE
  Delete "$INSTDIR\cf-desktop.exe.old"
  Delete "$INSTDIR\cf-host.exe.old"
  Delete "$INSTDIR\cf4.exe.old"
  Delete "$INSTDIR\agent-desktop.exe.old"
  Delete "$INSTDIR\WebView2Loader.dll.old"
  Delete "$INSTDIR\conpty.dll.old"
  Delete "$INSTDIR\OpenConsole.exe.old"
!macroend

!insertmacro CF4_FUNCTIONS ""
!insertmacro CF4_FUNCTIONS "un."

Section "ConsensFlow 4" SecMain
  ; The window first: a running window would start a stopped host again.
  Call CF4CloseDesktop
  ${If} $KeepHost == 1
    DetailPrint "/KEEP_HOST: the running host is left as it is."
  ${Else}
    Call CF4StopHost
  ${EndIf}
  Call CF4WaitUnlocked
  ${If} $R5 != 0
    !insertmacro CF4_SET_ASIDE_IF_LOCKED "cf-desktop.exe"
    !insertmacro CF4_SET_ASIDE_IF_LOCKED "cf-host.exe"
    !insertmacro CF4_SET_ASIDE_IF_LOCKED "cf4.exe"
    !insertmacro CF4_SET_ASIDE_IF_LOCKED "agent-desktop.exe"
    !insertmacro CF4_SET_ASIDE_IF_LOCKED "WebView2Loader.dll"
    !insertmacro CF4_SET_ASIDE_IF_LOCKED "conpty.dll"
    !insertmacro CF4_SET_ASIDE_IF_LOCKED "OpenConsole.exe"
  ${EndIf}
  ; Copies set aside by an earlier install, once nothing holds them (in use: left for next time).
  !insertmacro CF4_DELETE_SET_ASIDE

  SetOutPath "$INSTDIR"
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
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ConsensFlow4" "Publisher" "Gabriel Voicu"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ConsensFlow4" "DisplayIcon" "$INSTDIR\cf-desktop.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ConsensFlow4" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ConsensFlow4" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ConsensFlow4" "EstimatedSize" "$0"
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ConsensFlow4" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ConsensFlow4" "NoRepair" 1

  ; /RELAUNCH (the in-app update): start the new window without waiting for it.
  ${If} $Relaunch == 1
  ${AndIf} ${FileExists} "$INSTDIR\cf-desktop.exe"
    Exec '"$INSTDIR\cf-desktop.exe"'
  ${EndIf}
SectionEnd

Section "Uninstall"
  Call un.CF4CloseDesktop
  Call un.CF4StopHost
  Call un.CF4WaitUnlocked

  Delete "$DESKTOP\ConsensFlow 4.lnk"
  Delete "$SMPROGRAMS\ConsensFlow 4\ConsensFlow 4.lnk"
  Delete "$SMPROGRAMS\ConsensFlow 4\Uninstall ConsensFlow 4.lnk"
  RMDir "$SMPROGRAMS\ConsensFlow 4"

  Delete "$INSTDIR\cf-desktop.exe"
  Delete "$INSTDIR\cf-host.exe"
  Delete "$INSTDIR\cf4.exe"
  Delete "$INSTDIR\agent-desktop.exe"
  Delete "$INSTDIR\agent-desktop.manifest.json"
  Delete "$INSTDIR\THIRD_PARTY_NOTICES.md"
  Delete "$INSTDIR\WebView2Loader.dll"
  Delete "$INSTDIR\conpty.dll"
  Delete "$INSTDIR\OpenConsole.exe"
  Delete "$INSTDIR\OpenConsole-LICENSE.txt"
  Delete "$INSTDIR\RELEASE-INFO.json"
  !insertmacro CF4_DELETE_SET_ASIDE
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"

  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ConsensFlow4"
  DeleteRegKey HKCU "Software\ConsensFlow4"
SectionEnd
