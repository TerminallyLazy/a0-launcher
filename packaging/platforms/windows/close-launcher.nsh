; Toolhelp exposes native and emulated process IDs from the 32-bit installer.
; Resolve each image path with QueryFullProcessImageNameW before requesting exit.
; Other launchers and Node interpreters on the machine must stay running.
!if ${NSIS_PTR_SIZE} != 4
  !error "Use the standard 32-bit Unicode NSIS installer stub."
!endif
!define PROCESSENTRY32W_SIZE 556

!macro DefineCloseLauncher PREFIX
Function ${PREFIX}CloseLauncher
  StrCpy $R0 0
  StrCpy $R1 0
  System::Alloc ${PROCESSENTRY32W_SIZE}
  Pop $0
  ${If} $0 == 0
    Abort "Could not inspect running processes."
  ${EndIf}
  System::Call '*$0(i ${PROCESSENTRY32W_SIZE})'
  inspect:
  StrCpy $R2 0
  System::Call 'kernel32::CreateToolhelp32Snapshot(i 2, i 0) p.r1'
  ${If} $1 == -1
    System::Free $0
    Abort "Could not inspect running processes."
  ${EndIf}
  System::Call 'kernel32::Process32FirstW(p r1, p r0) i.r2'
  ${While} $2 != 0
    System::Call '*$0(i, i, i .r3)'
    System::Call 'kernel32::OpenProcess(i 0x1000, i 0, i r3) p.r4'
    ${If} $4 != 0
      System::Call 'kernel32::QueryFullProcessImageNameW(p r4, i 0, w .r5, *i ${NSIS_MAX_STRLEN}) i.r6'
      ${If} $6 != 0
        ${If} $5 == "$INSTDIR\${APP_EXECUTABLE_FILENAME}"
        ${OrIf} $5 == "$INSTDIR\${PRODUCT_NAME}.exe"
        ; Stop workers left by older Launcher versions during an upgrade.
        ${OrIf} $5 == "$INSTDIR\launcher\node.exe"
          StrCpy $R2 1
          ${If} $R1 == 0
            MessageBox MB_OKCANCEL|MB_ICONEXCLAMATION "Close ${PRODUCT_NAME} to continue?" /SD IDOK IDOK proceed
            SetErrorLevel 1
            Quit
            proceed:
            StrCpy $R1 1
            !insertmacro WriteA0LauncherInstallerLog "Closing running Launcher processes under $INSTDIR."
          ${EndIf}
          ${If} $R0 == 0
            nsExec::Exec /TIMEOUT=5000 '"$SYSDIR\taskkill.exe" /PID $3'
            Pop $7
          ${ElseIf} $R0 == 10
            nsExec::Exec /TIMEOUT=5000 '"$SYSDIR\taskkill.exe" /PID $3 /F'
            Pop $7
          ${EndIf}
        ${EndIf}
      ${EndIf}
      System::Call 'kernel32::CloseHandle(p r4)'
    ${EndIf}
    System::Call 'kernel32::Process32NextW(p r1, p r0) i.r2'
  ${EndWhile}
  System::Call 'kernel32::CloseHandle(p r1)'
  ${If} $R2 != 0
    ${If} $R0 >= 30
      System::Free $0
      Abort "Close ${PRODUCT_NAME} and try again."
    ${EndIf}
    Sleep 1000
    IntOp $R0 $R0 + 1
    Goto inspect
  ${EndIf}
  System::Free $0
FunctionEnd
!macroend

!insertmacro DefineCloseLauncher ""
!insertmacro DefineCloseLauncher "un."
