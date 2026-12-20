!include "LogicLib.nsh"

Var A0LauncherInstallerLogPath
Var A0LauncherInstallerLogHandle
Var A0LauncherUserDataBackup
Var A0LauncherProductDataBackup
Var A0LauncherRestoreConflicts
Var A0LauncherPreviousUninstallString

!macro WriteA0LauncherInstallerLog MESSAGE
  StrCpy $A0LauncherInstallerLogPath "$APPDATA\${APP_PACKAGE_NAME}\logs"
  ${If} $A0LauncherUserDataBackup != ""
    StrCpy $A0LauncherInstallerLogPath "$A0LauncherUserDataBackup\logs"
  ${EndIf}
  CreateDirectory "$A0LauncherInstallerLogPath"
  ClearErrors
  FileOpen $A0LauncherInstallerLogHandle "$A0LauncherInstallerLogPath\launcher-installer.log" a
  ${IfNot} ${Errors}
    FileSeek $A0LauncherInstallerLogHandle 0 END
    FileWrite $A0LauncherInstallerLogHandle "[a0-launcher-installer] ${MESSAGE}$\r$\n"
    FileClose $A0LauncherInstallerLogHandle
  ${EndIf}
  ClearErrors
!macroend

; Electron uninstallers can delete both the package and product directories.
; Keep each profile separate even when both contain real Launcher state.
!macro RestoreA0LauncherProfile PROFILE BACKUP
  ${If} ${BACKUP} != ""
    !if "${PROFILE}" == "${APP_PACKAGE_NAME}"
      ; A previous uninstaller can leave this log behind in the package profile.
      Delete "$APPDATA\${PROFILE}\logs\launcher-installer.log"
      RMDir "$APPDATA\${PROFILE}\logs"
      RMDir "$APPDATA\${PROFILE}"
    !endif
    ClearErrors
    Rename "${BACKUP}" "$APPDATA\${PROFILE}"
    ${If} ${Errors}
      StrCpy $A0LauncherRestoreConflicts "$A0LauncherRestoreConflicts$\r$\n${BACKUP}"
    ${EndIf}
    StrCpy ${BACKUP} ""
  ${EndIf}
!macroend

Function A0LauncherRestoreUserData
  StrCpy $A0LauncherRestoreConflicts ""
  !insertmacro RestoreA0LauncherProfile "${APP_PACKAGE_NAME}" $A0LauncherUserDataBackup
  !insertmacro RestoreA0LauncherProfile "${PRODUCT_NAME}" $A0LauncherProductDataBackup
  ${If} $A0LauncherRestoreConflicts != ""
    MessageBox MB_OK|MB_ICONSTOP "Restore the preserved Launcher settings before retrying installation.$A0LauncherRestoreConflicts" /SD IDOK
    SetErrorLevel 1
    Quit
  ${EndIf}
FunctionEnd

Function A0LauncherRecoverUserData
  ${If} ${FileExists} "$APPDATA\${APP_PACKAGE_NAME}-installer-backup"
    StrCpy $A0LauncherUserDataBackup "$APPDATA\${APP_PACKAGE_NAME}-installer-backup"
  ${EndIf}
  ${If} ${FileExists} "$APPDATA\${PRODUCT_NAME}-installer-backup"
    StrCpy $A0LauncherProductDataBackup "$APPDATA\${PRODUCT_NAME}-installer-backup"
  ${EndIf}
  Call A0LauncherRestoreUserData
  !insertmacro WriteA0LauncherInstallerLog "Installer initialized for $INSTDIR."
FunctionEnd

!macro PreserveA0LauncherProfile PROFILE BACKUP
  ${If} ${BACKUP} == ""
  ${AndIf} ${FileExists} "$APPDATA\${PROFILE}"
    StrCpy ${BACKUP} "$APPDATA\${PROFILE}-installer-backup"
    ClearErrors
    Rename "$APPDATA\${PROFILE}" "${BACKUP}"
    ${If} ${Errors}
      StrCpy ${BACKUP} ""
      ; Roll back any earlier rename before stopping, even during silent setup.
      Call A0LauncherRestoreUserData
      MessageBox MB_OK|MB_ICONSTOP "Could not preserve Launcher settings. Installation stopped before removing the existing app." /SD IDOK
      SetErrorLevel 1
      Quit
    ${EndIf}
  ${EndIf}
!macroend

Function A0LauncherPreserveUserData
  ReadRegStr $A0LauncherPreviousUninstallString HKCU "${UNINSTALL_REGISTRY_KEY}" UninstallString
  ${If} $A0LauncherPreviousUninstallString != ""
    !insertmacro PreserveA0LauncherProfile "${APP_PACKAGE_NAME}" $A0LauncherUserDataBackup
    !insertmacro PreserveA0LauncherProfile "${PRODUCT_NAME}" $A0LauncherProductDataBackup
  ${EndIf}
FunctionEnd

Function .onInstFailed
  Call A0LauncherRestoreUserData
FunctionEnd

Function .onGUIEnd
  Call A0LauncherRestoreUserData
FunctionEnd
