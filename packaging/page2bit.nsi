; Page2Bit per-user Windows installer (NSIS 3, Unicode).
;
; Built by packaging/build-page2bit.ps1:
;   makensis -DVERSION=0.1.43 -DSTAGE=<staged dir> -DOUTFILE=<setup.exe> packaging/page2bit.nsi
;
; Installs into %LOCALAPPDATA%\Page2Bit without administrator rights, registers
; per-user context-menu verbs through `page2bit.exe integrate install`, and
; removes the whole directory (app, settings, cache, migrated UniDoc pack) on
; uninstall. It never touches %LOCALAPPDATA%\PdfToAll.

!ifndef VERSION
  !error "VERSION must be defined (-DVERSION=0.1.43)"
!endif
!ifndef STAGE
  !error "STAGE must be defined (-DSTAGE=<staged files dir>)"
!endif
!ifndef OUTFILE
  !define OUTFILE "Page2Bit_${VERSION}_x64-setup.exe"
!endif

Unicode true
Name "Page2Bit ${VERSION}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Page2Bit"
InstallDirRegKey HKCU "Software\Page2Bit" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!include "MUI2.nsh"
!include "LogicLib.nsh"

!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\page2bit.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Start Page2Bit"
!define MUI_FINISHPAGE_NOREBOOTSUPPORT

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${STAGE}\LICENSE"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

Section "Page2Bit" SecMain
  SectionIn RO
  SetShellVarContext current
  SetOutPath "$INSTDIR"
  File /oname=page2bit.exe "${STAGE}\page2bit.exe"
  File /oname=pdfium.dll "${STAGE}\pdfium.dll"
  File /oname=LICENSE "${STAGE}\LICENSE"
  File /oname=THIRD_PARTY_LICENSES.txt "${STAGE}\THIRD_PARTY_LICENSES.txt"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  WriteRegStr HKCU "Software\Page2Bit" "InstallDir" "$INSTDIR"

  CreateDirectory "$SMPROGRAMS"
  CreateShortcut "$SMPROGRAMS\Page2Bit.lnk" "$INSTDIR\page2bit.exe"

  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Page2Bit" "DisplayName" "Page2Bit"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Page2Bit" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Page2Bit" "Publisher" "Page2Bit"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Page2Bit" "DisplayIcon" "$INSTDIR\page2bit.exe,0"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Page2Bit" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Page2Bit" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Page2Bit" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Page2Bit" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Page2Bit" "NoRepair" 1

  ; Per-user Explorer context-menu verbs (HKCU\Software\Classes\SystemFileAssociations).
  ExecWait '"$INSTDIR\page2bit.exe" integrate install' $0
  ${If} $0 != 0
    MessageBox MB_ICONSTOP|MB_OK "Page2Bit context menu integration failed (page2bit.exe integrate install exited with code $0)." /SD IDOK
    SetErrorLevel 1
    Abort
  ${EndIf}
SectionEnd

Section "Uninstall"
  SetShellVarContext current
  ; Remove context-menu verbs before the executable is deleted.
  ExecWait '"$INSTDIR\page2bit.exe" integrate uninstall'
  Delete "$SMPROGRAMS\Page2Bit.lnk"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Page2Bit"
  DeleteRegKey HKCU "Software\Page2Bit"
  ; Removes page2bit.exe, pdfium.dll and uninstall.exe from the chosen install dir.
  RMDir /r "$INSTDIR"
  ; Removes application state (settings, cache, OCR data and the UniDoc pack)
  ; even when the user installed the app into a custom $INSTDIR. Never touches
  ; %LOCALAPPDATA%\PdfToAll.
  RMDir /r "$LOCALAPPDATA\Page2Bit"
SectionEnd
