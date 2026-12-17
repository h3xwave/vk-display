; REL-2b: interactive Windows x64 setup for a new folder, never an upgrade.
Unicode true
RequestExecutionLevel user
CRCCheck force
AllowSkipFiles off
SetCompressor /SOLID lzma
!include LogicLib.nsh
!include WinVer.nsh
!include x64.nsh
!include owned_windows_files.nsh

!ifndef INSTALLER_VERSION
  !error "Build the checked payload with vk-packaging package-installer"
!endif
!include owned-build.nsh
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\VK Display per-user"
Name "VK Display ${INSTALLER_VERSION} (per-user first install)"
OutFile "vk-display-setup.exe"
InstallDir "$LOCALAPPDATA\Programs\VK Display"
DirText "First install only. Choose a NEW 'VK Display' folder (or 'VK Display Test', etc.) directly under your Local AppData Programs folder. Do not reuse an installed or portable folder."
ShowInstDetails show
ShowUninstDetails show
PageEx directory
  PageCallbacks "" "" ConfirmFreshDirectory
PageExEnd
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles

Var ProgramsRoot
Var CheckedPath
Var Attributes
Var WinError
Var Issue
Var SessionLock

!macro GuardOneSetup
  ; Hold an ordinary process handle until setup exits; no other process is touched.
  System::Call 'kernel32::CreateMutexW(p 0, i 0, w "Local\vk-display-per-user-setup") p.r0 ?e'
  Pop $1
  StrCpy $SessionLock $0
  ${If} $SessionLock == 0
  ${OrIf} $1 == 183
    MessageBox MB_OK|MB_ICONSTOP "Close the other VK Display setup or uninstaller and try again."
    SetErrorLevel 1
    Abort
  ${EndIf}
!macroend

; Only known local, stable paths under this Windows user's LocalAppData are
; supported. These checks are not protection against concurrent redirection
; by someone who can already change the user's filesystem mappings.
!macro CommonPathChecks Prefix
Function ${Prefix}ReadAttributes
  System::Call 'kernel32::GetFileAttributesW(w "$CheckedPath") i.r0 ?e'
  StrCpy $Attributes $0
  Pop $WinError
FunctionEnd

Function ${Prefix}CheckAppDirectory
  StrCpy $Issue "Choose a new VK Display folder directly under the current user's local Programs folder. Redirected, non-local and unsupported paths are not installed to."
  StrCpy $ProgramsRoot "$LOCALAPPDATA\Programs"

  ; Check the underlying DOS mapping before asking for path metadata.
  StrCpy $0 "$LOCALAPPDATA" 3
  StrCpy $3 $0 2 1
  StrCmp $3 ":\" 0 done
  StrCpy $0 "$LOCALAPPDATA" 2
  System::Call 'kernel32::QueryDosDeviceW(w r0, w .r4, i ${NSIS_MAX_STRLEN}) i.r3'
  StrCmp $3 "0" done
  StrLen $5 "\Device\HarddiskVolume"
  StrCpy $3 $4 $5
  StrCmp $3 "\Device\HarddiskVolume" 0 done
  StrCpy $4 $4 "" $5
  StrLen $6 $4
  StrCmp $6 "0" done
  System::Call 'shlwapi::StrSpnW(w r4, w "0123456789") i.r3'
  StrCmp $3 $6 0 done

  ; First check the scope and folder name without touching the chosen path.
  StrLen $1 "$ProgramsRoot\"
  StrCpy $2 "$INSTDIR" $1
  StrCmp $2 "$ProgramsRoot\" 0 done
  StrCpy $4 "$INSTDIR" "" $1
  StrCpy $2 $4 10
  StrCmp $2 "VK Display" 0 done
  ${If} $4 != "VK Display"
    StrCpy $2 $4 1 10
    StrCmp $2 " " 0 done
  ${EndIf}
  StrCpy $2 $4 1 -1
  StrCmp $2 " " done
  StrLen $6 $4
  IntCmp $6 64 name_length_ok name_length_ok done
name_length_ok:
  System::Call 'shlwapi::StrSpnW(w r4, w "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789 _-") i.r3'
  StrCmp $3 $6 0 done
  StrLen $6 "$INSTDIR"
  IntCmp $6 220 path_length_ok path_length_ok done
path_length_ok:

  ; The app normally reads the distinct roaming profile when later launched.
  ; The installer itself never reads or changes its contents.
  ReadEnvStr $4 "APPDATA"
  StrCmp $4 "" done
  ClearErrors
  GetFullPathName $4 "$4\vk-display"
  IfErrors done
  StrCmp "$INSTDIR" $4 done
  StrLen $5 "$INSTDIR\"
  StrCpy $3 $4 $5
  StrCmp $3 "$INSTDIR\" done
  StrLen $5 "$4\"
  StrCpy $3 "$INSTDIR" $5
  StrCmp $3 "$4\" done

  ; Walk from the verified drive root to LocalAppData; stop before a
  ; discovered reparse point. Programs need not exist on a fresh account.
  StrLen $2 "$LOCALAPPDATA"
  StrCpy $1 3
  StrCpy $CheckedPath "$LOCALAPPDATA" 3
  Call ${Prefix}ReadAttributes
  IntOp $3 $Attributes & 0x00441410
  IntCmp $3 16 walk done done
walk:
  IntCmp $1 $2 probe_next next_char done
next_char:
  StrCpy $3 "$LOCALAPPDATA" 1 $1
  StrCmp $3 "\" probe_next advance
probe_next:
  StrCpy $CheckedPath "$LOCALAPPDATA" $1
  Call ${Prefix}ReadAttributes
  IntOp $3 $Attributes & 0x00441410
  IntCmp $3 16 +1 done done
  IntCmp $1 $2 check_programs advance done
advance:
  IntOp $1 $1 + 1
  Goto walk

check_programs:
  StrCpy $CheckedPath $ProgramsRoot
  Call ${Prefix}ReadAttributes
  ${If} $Attributes == -1
    StrCmp $WinError "2" accepted
    StrCmp $WinError "3" accepted done
  ${EndIf}
  IntOp $3 $Attributes & 0x00441410
  IntCmp $3 16 accepted done done
accepted:
  StrCpy $Issue ""
done:
FunctionEnd
!macroend

!insertmacro CommonPathChecks ""
!insertmacro CommonPathChecks "un."
!insertmacro OwnedFileOperations ""
!insertmacro OwnedFileOperations "un."

Function .onInit
  ${IfNot} ${AtLeastWin10}
  ${OrIfNot} ${IsNativeAMD64}
    MessageBox MB_OK|MB_ICONSTOP "Requires Windows 10 or newer on x64." /SD IDOK
    SetErrorLevel 1
    Abort
  ${EndIf}
  IfSilent 0 interactive
  SetErrorLevel 1
  Abort
interactive:
  SetShellVarContext current
  SetRegView 64
  !insertmacro GuardOneSetup
FunctionEnd

Function CheckFreshInstallation
  Call CheckAppDirectory
  StrCmp $Issue "" 0 done

  ClearErrors
  EnumRegValue $0 HKCU "${UNINSTALL_KEY}" 0
  IfErrors check_directory
  StrCpy $Issue "This user already has a registered VK Display installation. This setup cannot upgrade or replace it."
  Return

check_directory:
  StrCpy $CheckedPath "$INSTDIR"
  Call ReadAttributes
  StrCmp $Attributes "-1" 0 occupied
  StrCmp $WinError "2" done
  StrCmp $WinError "3" done
  StrCpy $Issue "Could not verify the new installation folder. Choose another folder."
  Return
occupied:
  StrCpy $Issue "The folder already exists. Setup cannot reuse an existing folder, including a portable copy or a previous installation."
done:
FunctionEnd

Function ConfirmFreshDirectory
  Call CheckFreshInstallation
  ${If} $Issue != ""
    MessageBox MB_OK|MB_ICONSTOP "$Issue"
    Abort
  ${EndIf}
  MessageBox MB_OKCANCEL|MB_ICONINFORMATION "Close VK Studio and exit its background daemon from the tray before continuing, including any portable copy. Setup does not check, stop or start programs. Upgrading an existing copy is not supported." IDOK proceed
  Abort
proceed:
FunctionEnd

Section "VK Display first installation"
  Call CheckFreshInstallation
  StrCmp $Issue "" 0 failed
  ; Reserve only a new installation directory. The atomic create fails
  ; if another installer already created this exact directory.
  System::Call 'kernel32::CreateDirectoryW(w "$ProgramsRoot", p 0) i.r0 ?e'
  Pop $WinError
  ${If} $0 == 0
  ${AndIf} $WinError != 183
    StrCpy $Issue "Could not create your local Programs folder."
    Goto failed
  ${EndIf}
  Call CheckFreshInstallation
  StrCmp $Issue "" 0 failed
  System::Call 'kernel32::CreateDirectoryW(w "$INSTDIR", p 0) i.r0'
  ${If} $0 == 0
    StrCpy $Issue "Could not reserve this new folder. Nothing will be overwritten."
    Goto failed
  ${EndIf}

  SetOutPath "$INSTDIR"
  SetOverwrite off
  ClearErrors
  File "payload/vk-daemon.exe"
  File "payload/vk-studio.exe"
  File "payload/LICENSE"
  File "payload/SOURCE-AND-NOTICES.zip"
  File "payload/INSTALLATION.txt"
  IfErrors incomplete
  WriteUninstaller "$INSTDIR\vk-display-uninstall.exe"
  IfErrors incomplete
  StrCpy $OwnedPath "$INSTDIR\vk-display-uninstall.exe"
  StrCpy $OwnedAction "capture"
  Call CheckOwnedFile
  StrCmp $OwnedResult "matched" 0 incomplete
  ClearErrors
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "VK Display (per-user)"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${INSTALLER_VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '$\"$INSTDIR\vk-display-uninstall.exe$\"'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  WriteRegStr HKCU "${UNINSTALL_KEY}" "OwnedFootprintSha256" "${OWNED_FOOTPRINT}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallerSha256" "$OwnedActual"
  IfErrors incomplete
  SetErrorLevel 0
  DetailPrint "Installed. Run vk-studio.exe manually after closing any other copy."
  Goto finished
incomplete:
  StrCpy $Issue "Installation did not finish. Setup will not delete or replace existing data. Inspect the selected folder before retrying."
failed:
  MessageBox MB_OK|MB_ICONSTOP "$Issue"
  SetErrorLevel 1
  Abort
finished:
SectionEnd

Function un.onInit
  IfSilent 0 interactive
  SetErrorLevel 1
  Abort
interactive:
  SetShellVarContext current
  SetRegView 64
  !insertmacro GuardOneSetup
FunctionEnd

Function un.CheckOwnedInstall
  Call un.CheckAppDirectory
  StrCmp $Issue "" 0 done
  StrCpy $Issue "This is not the verified per-user installation folder. No files were removed."
  ReadRegStr $0 HKCU "${UNINSTALL_KEY}" "InstallLocation"
  StrCmp $0 "$INSTDIR" 0 done
  ReadRegStr $0 HKCU "${UNINSTALL_KEY}" "OwnedFootprintSha256"
  StrCmp $0 "${OWNED_FOOTPRINT}" 0 done
  ReadRegStr $InstalledUninstallerSha HKCU "${UNINSTALL_KEY}" "UninstallerSha256"
  StrLen $0 $InstalledUninstallerSha
  StrCmp $0 "64" 0 done
  StrCpy $CheckedPath "$INSTDIR"
  Call un.ReadAttributes
  IntOp $3 $Attributes & 0x00441410
  IntCmp $3 16 +1 done done
  StrCpy $CheckedPath "$INSTDIR\portable.flag"
  Call un.ReadAttributes
  StrCmp $Attributes "-1" 0 done
  StrCmp $WinError "2" 0 done
  StrCpy $Issue ""
done:
FunctionEnd

Function un.ProcessOwnedFiles
  StrCpy $Issue ""
  !insertmacro ProcessOwnedFile "vk-daemon.exe" "${OWNED_DAEMON}"
  !insertmacro ProcessOwnedFile "vk-studio.exe" "${OWNED_STUDIO}"
  !insertmacro ProcessOwnedFile "LICENSE" "${OWNED_LICENSE}"
  !insertmacro ProcessOwnedFile "SOURCE-AND-NOTICES.zip" "${OWNED_NOTICES}"
  !insertmacro ProcessOwnedFile "INSTALLATION.txt" "${OWNED_NOTES}"
FunctionEnd

Function un.RemoveRegistration
  ; Use a nonrecursive delete so a failed removal does not partly blank the
  ; original entry. It must still be available to retry with this EXE intact.
  StrCpy $Issue "Could not remove or verify the current user's uninstall registration. The uninstaller was kept; retry from the existing entry if it remains listed."
  System::Call 'advapi32::RegDeleteKeyExW(p 0x80000001, w "${UNINSTALL_KEY}", i 0x0100, i 0) i.r0'
  StrCmp $0 "0" 0 done
  System::Call 'advapi32::RegOpenKeyExW(p 0x80000001, w "${UNINSTALL_KEY}", i 0, i 0x00020119, *p .r1) i.r0'
  ${If} $0 == 0
    System::Call 'advapi32::RegCloseKey(p r1) i'
    Return
  ${EndIf}
  StrCmp $0 "2" 0 done ; ERROR_FILE_NOT_FOUND: verified absent.
  StrCpy $Issue ""
done:
FunctionEnd

Function un.VerifyUninstaller
  !insertmacro ProcessOwnedFile "vk-display-uninstall.exe" "$InstalledUninstallerSha"
FunctionEnd

Function un.FinalizeRegistration
  ; Recheck the uninstaller before touching the registration. The original
  ; entry is left available if the file is no longer verified.
  StrCpy $OwnedAction "verify"
  Call un.VerifyUninstaller
  StrCmp $Issue "" 0 done
  Call un.RemoveRegistration
  StrCmp $Issue "" 0 done
  StrCpy $OwnedPath "$INSTDIR\vk-display-uninstall.exe"
  StrCpy $OwnedExpected "$InstalledUninstallerSha"
  StrCpy $OwnedAction "remove"
  Call un.CheckOwnedFile
  StrCmp $OwnedResult "matched" empty_dir
  StrCmp $OwnedResult "missing" empty_dir
  StrCpy $Issue "The registration was removed, but the remaining uninstaller could not be verified or removed. It was not registered again."
  Goto done
empty_dir:
  RMDir "$INSTDIR" ; Nonrecursive: never remove user-created files.
done:
FunctionEnd

Section "Uninstall"
  Call un.CheckOwnedInstall
  StrCmp $Issue "" 0 stopped
  ; Check the whole fixed ownership list before any authorized removal.
  StrCpy $OwnedAction "verify"
  Call un.ProcessOwnedFiles
  StrCmp $Issue "" 0 stopped
  Call un.VerifyUninstaller
  StrCmp $Issue "" 0 stopped
  MessageBox MB_OKCANCEL|MB_ICONINFORMATION "Close Studio and exit its tray daemon yourself. Remove only verified VK Display files from this registered install? Your settings and extra files are not removed." IDOK confirmed
  Abort

confirmed:
  Call un.CheckOwnedInstall
  StrCmp $Issue "" 0 stopped
  StrCpy $OwnedAction "verify"
  Call un.VerifyUninstaller
  StrCmp $Issue "" 0 stopped
  StrCpy $OwnedAction "remove"
  Call un.ProcessOwnedFiles
  StrCmp $Issue "" 0 stopped
  Call un.FinalizeRegistration
  StrCmp $Issue "" done

stopped:
  MessageBox MB_OK|MB_ICONSTOP "$Issue"
  SetErrorLevel 1
  Abort
done:
SectionEnd
