; Puts the engine (uncoild) and the command line (uncoil) in the app's installer, under its one administrator
; prompt. Tauri's NSIS template includes this file (tauri.windows.conf.json, "installerHooks").
;
; The engine's own part is scripts/install-task.ps1 and uninstall-task.ps1, the same scripts a manual install
; runs, so the logon task and the checks on the copied file live in one place. The engine always goes to
; %ProgramFiles%\uncoil, where only administrators can write, even when the app is put in another folder.

; NSIS is a 32-bit program: Sysnative is the way past WOW64 to the 64-bit PowerShell. In the 32-bit one,
; "Program Files" would be "Program Files (x86)".
!define UNCOIL_POWERSHELL '"$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass'
!define UNCOIL_SCRIPTS "${__FILEDIR__}\..\..\..\..\scripts"

Var UncoilUser
Var UncoilDomain
Var UncoilArgs
Var UncoilResult

; Runs when the wizard opens (Tauri's template leaves this MUI hook free).
!define MUI_CUSTOMFUNCTION_GUIINIT UncoilGuiInit

; WTSQuerySessionInformationW for this session: 5 = WTSUserName, 7 = WTSDomainName.
!macro UncoilSessionInfo Class Result
  StrCpy ${Result} ""
  System::Call 'wtsapi32::WTSQuerySessionInformationW(p 0, i -1, i ${Class}, *p .r1, *i .r2) i .r0'
  ${If} $0 <> 0
    System::Call 'kernel32::lstrcpynW(w .r2, p r1, i ${NSIS_MAX_STRLEN})'
    StrCpy ${Result} $2
    System::Call 'wtsapi32::WTSFreeMemory(p r1)'
  ${EndIf}
!macroend

; Inserted outside any section, after the template has declared the variables used here.
!macro NSIS_HOOK_PREFINISHPAGE
  ; Over an older version, the template preselects "Uninstall before installing", which would also remove the
  ; optional OpenRGB task and its settings. Preselect installing over it instead (option 2); the choice stays.
  Function UncoilGuiInit
    ReadRegStr $0 SHCTX "${UNINSTKEY}" "DisplayVersion"
    ${If} $0 != ""
      ${If} $0 != "${VERSION}"
        StrCpy $ReinstallPageCheck 2
      ${EndIf}
      ; a passive install (/P) over any version updates it in place
      ${If} $PassiveMode = 1
        StrCpy $UpdateMode 1
      ${EndIf}
    ${EndIf}
  FunctionEnd
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; both are built next to the app's executable
  !searchreplace UNCOIL_ENGINE "${MAINBINARYSRCPATH}" "${MAINBINARYNAME}.exe" "uncoild.exe"
  !searchreplace UNCOIL_CLI "${MAINBINARYSRCPATH}" "${MAINBINARYNAME}.exe" "uncoil.exe"
  File "/oname=$INSTDIR\uncoil.exe" "${UNCOIL_CLI}"
  CreateDirectory "$PROGRAMFILES64\uncoil"
  CreateDirectory "$PROGRAMFILES64\uncoil\_setup"
  File "/oname=$PROGRAMFILES64\uncoil\_setup\uncoild.exe" "${UNCOIL_ENGINE}"
  File "/oname=$PROGRAMFILES64\uncoil\_setup\install-task.ps1" "${UNCOIL_SCRIPTS}\install-task.ps1"

  ; The engine runs as whoever is signed in here, who isn't always the administrator who answered the prompt.
  !insertmacro UncoilSessionInfo 5 $UncoilUser
  !insertmacro UncoilSessionInfo 7 $UncoilDomain
  StrCpy $UncoilArgs "-KeepOptions"
  ${If} $UncoilUser != ""
    ${If} $UncoilDomain != ""
      StrCpy $UncoilArgs '$UncoilArgs -User "$UncoilDomain\$UncoilUser"'
    ${Else}
      StrCpy $UncoilArgs '$UncoilArgs -User "$UncoilUser"'
    ${EndIf}
  ${EndIf}

  DetailPrint "Setting up the lighting engine..."
  nsExec::ExecToLog '${UNCOIL_POWERSHELL} -File "$PROGRAMFILES64\uncoil\_setup\install-task.ps1" $UncoilArgs'
  Pop $UncoilResult
  Delete "$PROGRAMFILES64\uncoil\_setup\uncoild.exe"
  Delete "$PROGRAMFILES64\uncoil\_setup\install-task.ps1"
  RMDir "$PROGRAMFILES64\uncoil\_setup"
  ${If} $UncoilResult != "0"
    DetailPrint "The lighting engine was not set up (result $UncoilResult)."
    SetErrorLevel 3
    MessageBox MB_ICONEXCLAMATION "The app is installed, but its lighting engine could not be set up, so your lights won't change yet.$\n$\nRun this installer again. If it still fails, the reason is in:$\n$PROGRAMFILES64\uncoil\install.log" /SD IDOK
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ; an update puts the files straight back, so it keeps the logon tasks
  ${If} $UpdateMode <> 1
    CreateDirectory "$PROGRAMFILES64\uncoil"
    CreateDirectory "$PROGRAMFILES64\uncoil\_setup"
    File "/oname=$PROGRAMFILES64\uncoil\_setup\uninstall-task.ps1" "${UNCOIL_SCRIPTS}\uninstall-task.ps1"
    DetailPrint "Removing the lighting engine..."
    nsExec::ExecToLog '${UNCOIL_POWERSHELL} -File "$PROGRAMFILES64\uncoil\_setup\uninstall-task.ps1"'
    Pop $UncoilResult
    Delete "$PROGRAMFILES64\uncoil\_setup\uninstall-task.ps1"
    RMDir "$PROGRAMFILES64\uncoil\_setup"
    RMDir "$PROGRAMFILES64\uncoil"
    ClearErrors
    ${If} $UncoilResult != "0"
      DetailPrint "The lighting engine was not fully removed (result $UncoilResult)."
      MessageBox MB_ICONEXCLAMATION "The lighting engine could not be fully removed. Look for uncoild.exe in $PROGRAMFILES64\uncoil and for the uncoil tasks in Task Scheduler." /SD IDOK
    ${EndIf}
  ${EndIf}
  Delete "$INSTDIR\uncoil.exe"
!macroend
