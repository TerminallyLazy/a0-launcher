Unicode true
!include "FileFunc.nsh"
!include "x64.nsh"

; Preserve the published per-user install record and uninstall filename.
!ifdef FIXTURE_GUID
  !include "fixture-identity.nsh"
  !define APP_GUID "launcher-fixture-${FIXTURE_GUID}"
!else
  !define APP_GUID "d7397e9a-6c3d-45ea-afc5-f4a979358e62"
!endif
!define INSTALL_REGISTRY_KEY "Software\${APP_GUID}"
!define UNINSTALL_REGISTRY_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_GUID}"
!define APP_EXECUTABLE_FILENAME "${APP_PACKAGE_NAME}.exe"
!define UNINSTALL_FILENAME "Uninstall ${PRODUCT_NAME}.exe"

Name "${PRODUCT_NAME}"
OutFile "${OUTPUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\${APP_PACKAGE_NAME}"
Icon "..\..\..\shell\assets\icon.ico"
UninstallIcon "..\..\..\shell\assets\icon.ico"
RequestExecutionLevel user
SetCompressor /SOLID lzma
AutoCloseWindow true
VIProductVersion "${VERSION}.0"
VIAddVersionKey ProductName "${PRODUCT_NAME}"
VIAddVersionKey FileDescription "${PRODUCT_NAME} Installer"
VIAddVersionKey FileVersion "${VERSION}"
VIAddVersionKey LegalCopyright "Agent Zero Team"
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles
UninstallText "Uninstall ${PRODUCT_NAME} and delete its settings, saved Instance connections and cached content? Your Agent Zero workspaces will be kept."

!include "installer.nsh"
!include "close-launcher.nsh"

Function .onInit
  !if "${ARCH}" == "arm64"
    ${IfNot} ${IsNativeARM64}
      Abort "This package requires Windows on ARM64."
    ${EndIf}
  !else
    ${IfNot} ${IsNativeAMD64}
      Abort "This package requires Windows on x64."
    ${EndIf}
  !endif
  System::Call 'kernel32::CreateMutexW(p 0, i 0, w "Local\${APP_GUID}") p.r0 ?e'
  Pop $1
  ${If} $0 == 0
  ${OrIf} $1 == 183
    Abort "A Launcher installer is already running."
  ${EndIf}
  SetRegView 64
  ReadRegStr $0 HKCU "${INSTALL_REGISTRY_KEY}" InstallLocation
  ${If} $0 != ""
    GetFullPathName $INSTDIR "$0"
  ${EndIf}
  Call A0LauncherRecoverUserData
FunctionEnd

Section
  Call CloseLauncher
  ; Only run the published uninstaller at the registered location. Never
  ; interpret the registry's UninstallString as a shell command.
  ReadRegStr $0 HKCU "${UNINSTALL_REGISTRY_KEY}" UninstallString
  ${If} $0 != ""
    InitPluginsDir
    ClearErrors
    CopyFiles /SILENT /FILESONLY "$INSTDIR\${UNINSTALL_FILENAME}" "$PLUGINSDIR"
    ${If} ${Errors}
      Abort "Could not prepare the previous Launcher uninstaller."
    ${EndIf}
    Call A0LauncherPreserveUserData
    ClearErrors
    ExecWait '"$PLUGINSDIR\${UNINSTALL_FILENAME}" /S /currentuser /KEEP_APP_DATA --updated _?=$INSTDIR' $0
    ${If} ${Errors}
    ${OrIf} $0 != 0
      Abort "Could not remove the previous Launcher."
    ${EndIf}
  ${EndIf}

  ClearErrors
  SetOutPath "$INSTDIR"
  File /r "${APP_DIR}\*"
  WriteUninstaller "$INSTDIR\${UNINSTALL_FILENAME}"
  ${If} ${Errors}
  ${OrIfNot} ${FileExists} "$INSTDIR\${APP_EXECUTABLE_FILENAME}"
  ${OrIfNot} ${FileExists} "$INSTDIR\launcher\app\assets\setup-showcase\slides.json"
  ${OrIfNot} ${FileExists} "$INSTDIR\launcher\package.json"
  ${OrIfNot} ${FileExists} "$INSTDIR\launcher\shell\build-info.json"
    Abort "Could not install the Launcher and its setup resources."
  ${EndIf}
  Call A0LauncherRestoreUserData

  ClearErrors
  WriteRegStr HKCU "${INSTALL_REGISTRY_KEY}" InstallLocation "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_REGISTRY_KEY}" DisplayName "${PRODUCT_NAME}"
  WriteRegStr HKCU "${UNINSTALL_REGISTRY_KEY}" DisplayVersion "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_REGISTRY_KEY}" DisplayIcon "$INSTDIR\Assets\icon.ico"
  WriteRegStr HKCU "${UNINSTALL_REGISTRY_KEY}" Publisher "Agent Zero Team"
  WriteRegStr HKCU "${UNINSTALL_REGISTRY_KEY}" UninstallString '"$INSTDIR\${UNINSTALL_FILENAME}"'
  WriteRegStr HKCU "${UNINSTALL_REGISTRY_KEY}" QuietUninstallString '"$INSTDIR\${UNINSTALL_FILENAME}" /S'
  WriteRegDWORD HKCU "${UNINSTALL_REGISTRY_KEY}" NoModify 1
  WriteRegDWORD HKCU "${UNINSTALL_REGISTRY_KEY}" NoRepair 1
  ${If} ${Errors}
    Abort "Could not register the Launcher in Windows."
  ${EndIf}

  CreateShortcut "$SMPROGRAMS\${PRODUCT_NAME}.lnk" "$INSTDIR\${APP_EXECUTABLE_FILENAME}" "" "$INSTDIR\Assets\icon.ico"
  CreateShortcut "$DESKTOP\${PRODUCT_NAME}.lnk" "$INSTDIR\${APP_EXECUTABLE_FILENAME}" "" "$INSTDIR\Assets\icon.ico"
  !insertmacro WriteA0LauncherInstallerLog "Installed ${VERSION} under $INSTDIR."
  ${If} ${Silent}
    ${GetParameters} $0
    ClearErrors
    ${GetOptions} $0 "--force-run" $1
    IfErrors done
  ${EndIf}
  Exec '"$INSTDIR\${APP_EXECUTABLE_FILENAME}"'
  done:
SectionEnd

Function un.onInit
  SetRegView 64
  ReadRegStr $0 HKCU "${INSTALL_REGISTRY_KEY}" InstallLocation
  ${If} $0 != $INSTDIR
    Abort "Launcher installation directory does not match the registered location."
  ${EndIf}
FunctionEnd

Section "uninstall"
  Call un.CloseLauncher
  !insertmacro WriteA0LauncherInstallerLog "Removing the Launcher from $INSTDIR."
  Delete "$SMPROGRAMS\${PRODUCT_NAME}.lnk"
  Delete "$DESKTOP\${PRODUCT_NAME}.lnk"
  Delete "$INSTDIR\${APP_EXECUTABLE_FILENAME}"
  Delete "$INSTDIR\${UNINSTALL_FILENAME}"
  Delete "$INSTDIR\Assets\icon.ico"
  RMDir "$INSTDIR\Assets"
  RMDir /r "$INSTDIR\launcher"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "${UNINSTALL_REGISTRY_KEY}"
  DeleteRegKey HKCU "${INSTALL_REGISTRY_KEY}"
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "--updated" $1
  ${If} ${Errors}
    RMDir /r "$APPDATA\${APP_PACKAGE_NAME}"
    ; Only remove a product-named directory identified as a Launcher profile.
    ${If} ${FileExists} "$APPDATA\${PRODUCT_NAME}\docker_manager\state.json"
      RMDir /r "$APPDATA\${PRODUCT_NAME}"
    ${EndIf}
  ${EndIf}
SectionEnd
