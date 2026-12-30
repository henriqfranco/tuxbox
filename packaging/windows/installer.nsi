; The Windows installer. packaging/package.sh runs it with the files in dist/windows/TuxBox.
; Installs for one user, so it needs no administrator.
Unicode true
; Like the program, so that it doesn’t install on a Windows that can’t run it.
Target amd64-unicode
!include MUI2.nsh
!include FileFunc.nsh
!include LogicLib.nsh

!define UNINSTALL "Software\Microsoft\Windows\CurrentVersion\Uninstall\TuxBox"
; “Open with” in the Explorer
!define OPEN "Software\Classes\Applications\tuxbox.exe"

Name TuxBox
OutFile ..\..\dist\TuxBox-${VERSION}-windows-x86_64-setup.exe
InstallDir $LOCALAPPDATA\Programs\TuxBox
InstallDirRegKey HKCU "${UNINSTALL}" InstallLocation
RequestExecutionLevel user
ManifestDPIAware true
BrandingText " "
SetCompressor /SOLID lzma
VIProductVersion ${VERSION}.0
VIAddVersionKey ProductName TuxBox
VIAddVersionKey FileDescription "TuxBox installer"
VIAddVersionKey FileVersion ${VERSION}
VIAddVersionKey LegalCopyright "© TuxBox contributors"

!define MUI_ICON tuxbox.ico
!define MUI_UNICON tuxbox.ico
!define MUI_WELCOMEFINISHPAGE_BITMAP side.bmp
!define MUI_FINISHPAGE_RUN $INSTDIR\tuxbox.exe
!insertmacro MUI_PAGE_LICENSE ..\..\dist\windows\TuxBox\LICENSE.txt
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE English

; Windows can't replace or remove a program while it runs.
!macro CLOSE un
    Function ${un}Close
        StrCpy $1 0
        IfFileExists $INSTDIR\tuxbox.exe 0 done
        try:
            ClearErrors
            FileOpen $0 $INSTDIR\tuxbox.exe a
            IfErrors 0 free
            IntOp $1 $1 + 1
            IntCmp $1 1 0 0 close
            MessageBox MB_OKCANCEL|MB_ICONEXCLAMATION "TuxBox is running. OK closes it, together with jobs that aren’t done." /SD IDOK IDOK close
            Abort
        close:
            IntCmp $1 20 0 kill
            MessageBox MB_OK|MB_ICONSTOP "TuxBox can’t be closed. Close it yourself and try again." /SD IDOK
            Abort
        kill:
            nsExec::Exec '"$SYSDIR\taskkill.exe" /f /im tuxbox.exe'
            Pop $0
            Sleep 500
            Goto try
        free:
            FileClose $0
        done:
    FunctionEnd
!macroend
!insertmacro CLOSE ""
!insertmacro CLOSE "un."

; TuxBox downloads the installer under this name to update itself, then closes and runs it.
Function .onInit
    ${If} $EXEFILE == "TuxBox-update.exe"
        SetSilent silent
    ${EndIf}
FunctionEnd

!macro OPENS type
    WriteRegStr HKCU "${OPEN}\SupportedTypes" ".${type}" ""
!macroend

Section
    Call Close
    SetOutPath $INSTDIR
    File ..\..\dist\windows\TuxBox\*.*
    WriteUninstaller $INSTDIR\uninstall.exe
    CreateShortcut $SMPROGRAMS\TuxBox.lnk $INSTDIR\tuxbox.exe

    WriteRegStr HKCU "${OPEN}\shell\open\command" "" '"$INSTDIR\tuxbox.exe" open "%1"'
    WriteRegStr HKCU "${OPEN}" FriendlyAppName TuxBox
    !insertmacro OPENS pdf
    !insertmacro OPENS jpg
    !insertmacro OPENS jpeg
    !insertmacro OPENS png
    !insertmacro OPENS webp
    !insertmacro OPENS heic
    !insertmacro OPENS tiff
    !insertmacro OPENS avif
    !insertmacro OPENS mp4
    !insertmacro OPENS mov
    !insertmacro OPENS webm
    !insertmacro OPENS mkv
    !insertmacro OPENS mp3
    !insertmacro OPENS m4a
    !insertmacro OPENS wav
    !insertmacro OPENS flac
    !insertmacro OPENS zip
    !insertmacro OPENS 7z

    WriteRegStr HKCU "${UNINSTALL}" DisplayName TuxBox
    WriteRegStr HKCU "${UNINSTALL}" DisplayVersion ${VERSION}
    WriteRegStr HKCU "${UNINSTALL}" DisplayIcon $INSTDIR\tuxbox.exe
    WriteRegStr HKCU "${UNINSTALL}" Publisher TuxBox
    WriteRegStr HKCU "${UNINSTALL}" InstallLocation $INSTDIR
    WriteRegStr HKCU "${UNINSTALL}" UninstallString '"$INSTDIR\uninstall.exe"'
    WriteRegStr HKCU "${UNINSTALL}" QuietUninstallString '"$INSTDIR\uninstall.exe" /S'
    WriteRegDWORD HKCU "${UNINSTALL}" NoModify 1
    WriteRegDWORD HKCU "${UNINSTALL}" NoRepair 1
    ${GetSize} $INSTDIR "/S=0K" $0 $1 $2
    WriteRegDWORD HKCU "${UNINSTALL}" EstimatedSize $0

    ; The app does this itself, because an installer like this one would cut off a long PATH.
    nsExec::Exec '"$INSTDIR\tuxbox.exe" add-to-path'
    Pop $0

    ${If} $EXEFILE == "TuxBox-update.exe"
        Exec '"$INSTDIR\tuxbox.exe"'
    ${EndIf}
SectionEnd

Section Uninstall
    Call un.Close
    nsExec::Exec '"$INSTDIR\tuxbox.exe" clean-up'
    Pop $0
    ; One by one, in case the folder has something else in it.
    Delete $INSTDIR\tuxbox.exe
    Delete $INSTDIR\tuxbox.com
    Delete $INSTDIR\LICENSE.txt
    Delete $INSTDIR\THIRD-PARTY.txt
    Delete $INSTDIR\uninstall.exe
    RMDir $INSTDIR
    Delete $SMPROGRAMS\TuxBox.lnk
    DeleteRegKey HKCU "${OPEN}"
    DeleteRegKey HKCU "${UNINSTALL}"
SectionEnd
