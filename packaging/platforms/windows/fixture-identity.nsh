; Derive every installation and profile name from the test identity. NSIS
; rejects redefined symbols so production names cannot be supplied alongside it.
!ifndef FIXTURE_GUID
  !error "A disposable installer test identity is required."
!endif
!define APP_PACKAGE_NAME "a0-launcher-installer-test-${FIXTURE_GUID}"
!define PRODUCT_NAME "Launcher Installer Test ${FIXTURE_GUID}"
