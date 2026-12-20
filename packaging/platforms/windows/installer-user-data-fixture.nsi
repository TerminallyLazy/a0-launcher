Unicode true
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "fixture-identity.nsh"
!define UNINSTALL_REGISTRY_KEY "Software\a0-launcher-installer-tests\${APP_PACKAGE_NAME}"
!define UNINSTALL_FILENAME "legacy-uninstaller.exe"
!include "installer.nsh"

Name "Launcher installer fixture"
OutFile "${TEST_ROOT}\fixture-${TEST_CASE}.exe"
InstallDir "${TEST_ROOT}\installed"
RequestExecutionLevel user
SilentInstall silent
SilentUnInstall silent
Function .onInit
  Call A0LauncherRecoverUserData
FunctionEnd

Section
  ${IfNot} ${FileExists} "$APPDATA\${APP_PACKAGE_NAME}\docker_manager\state.json"
  ${OrIfNot} ${FileExists} "$APPDATA\${PRODUCT_NAME}\docker_manager\state.json"
    SetErrorLevel 3
    Quit
  ${EndIf}
  CreateDirectory "$INSTDIR"
  WriteUninstaller "$INSTDIR\${UNINSTALL_FILENAME}"
  WriteRegStr HKCU "${UNINSTALL_REGISTRY_KEY}" UninstallString "$INSTDIR\${UNINSTALL_FILENAME}"
  Call A0LauncherPreserveUserData
  ClearErrors
  ExecWait '"$INSTDIR\${UNINSTALL_FILENAME}" /S _?=$INSTDIR' $0
  ${If} ${Errors}
  ${OrIf} $0 != 0
  ${OrIfNot} ${FileExists} "${TEST_ROOT}\legacy-${TEST_CASE}.ran"
    Call A0LauncherRestoreUserData
    SetErrorLevel 3
    Quit
  ${EndIf}
  !if "${TEST_CASE}" == "failure"
    Abort "Simulated extraction failure"
  !endif
  !if "${TEST_CASE}" == "package-conflict"
    !define CONFLICT_PROFILE "${APP_PACKAGE_NAME}"
  !else if "${TEST_CASE}" == "product-conflict"
    !define CONFLICT_PROFILE "${PRODUCT_NAME}"
  !endif
  !ifdef CONFLICT_PROFILE
    CreateDirectory "$APPDATA\${CONFLICT_PROFILE}"
    FileOpen $0 "$APPDATA\${CONFLICT_PROFILE}\new-user-data.txt" w
    FileWrite $0 "New state must survive"
    FileClose $0
  !endif
  Call A0LauncherRestoreUserData
SectionEnd

Section "uninstall"
  !insertmacro WriteA0LauncherInstallerLog "Simulated legacy uninstall."
  RMDir /r "$APPDATA\${APP_PACKAGE_NAME}"
  RMDir /r "$APPDATA\${PRODUCT_NAME}"
  DeleteRegKey HKCU "${UNINSTALL_REGISTRY_KEY}"
  FileOpen $0 "${TEST_ROOT}\legacy-${TEST_CASE}.ran" w
  FileWrite $0 "done"
  FileClose $0
SectionEnd
