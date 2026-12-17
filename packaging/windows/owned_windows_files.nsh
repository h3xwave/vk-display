; Operate only on a caller-selected member of this installer’s fixed list.
; The caller validates the registered, stable LocalAppData directory first.
; Hash the regular local file and, if requested, mark that SAME handle for
; deletion. This is deliberately not a path-based Delete after a hash check.
Var OwnedPath
Var OwnedExpected
Var OwnedAction
Var OwnedActual
Var OwnedResult
Var InstalledUninstallerSha

!macro OwnedFileOperations Prefix
Function ${Prefix}CheckOwnedFile
  StrCpy $OwnedResult "blocked"
  StrCpy $OwnedActual ""
  StrCpy $0 "-1" ; file handle
  StrCpy $1 "0"  ; fixed read buffer, first used for attributes
  StrCpy $2 "0"  ; hash handle
  StrCpy $4 "0"  ; SHA-256 algorithm handle
  StrCpy $5 "0"  ; digest buffer

  ; Stop on observed directories, reparse points and offline objects even
  ; before opening. Recheck the object itself with its un-followed handle.
  System::Call 'kernel32::GetFileAttributesW(w "$OwnedPath") i.r7 ?e'
  Pop $9
  ${If} $7 == -1
    ${If} $9 == 2
    ${AndIf} $OwnedAction != "capture"
      StrCpy $OwnedResult "missing"
    ${EndIf}
    Goto cleanup
  ${EndIf}
  IntOp $7 $7 & 0x00441410
  StrCmp $7 "0" 0 cleanup
  StrCpy $8 "0x80000000" ; GENERIC_READ
  ${If} $OwnedAction == "remove"
    StrCpy $8 "0x80010000" ; Include DELETE only after explicit confirmation.
  ${EndIf}
  ; No sharing of writes/deletes. OPEN_EXISTING | OPEN_REPARSE_POINT, no
  ; handle or section that touches a different target at the same leaf.
  System::Call 'kernel32::CreateFileW(w "$OwnedPath", i r8, i 1, p 0, i 3, i 0x00200000, p 0) p.r0'
  StrCmp $0 "-1" cleanup
  System::Call 'kernel32::GetFileType(p r0) i.r7'
  StrCmp $7 "1" 0 cleanup ; FILE_TYPE_DISK
  System::Alloc 65536
  Pop $1
  StrCmp $1 "0" cleanup
  System::Call 'kernel32::GetFileInformationByHandleEx(p r0, i 9, p r1, i 8) i.r7'
  StrCmp $7 "0" cleanup
  System::Call '*$1(i.r7,i.r9)' ; FILE_ATTRIBUTE_TAG_INFO
  IntOp $7 $7 & 0x00441410
  StrCmp $7 "0" 0 cleanup
  StrCmp $9 "0" 0 cleanup
  ; Query the opened object before reading any bytes. Refuse an unexpected
  ; resolved path even when separate ancestor checks had appeared normal.
  System::Call 'kernel32::GetFinalPathNameByHandleW(p r0, w .r7, i ${NSIS_MAX_STRLEN}, i 0) i.r9'
  StrCmp $9 "0" cleanup
  IntCmp $9 ${NSIS_MAX_STRLEN} cleanup +1 cleanup
  StrCmp $7 "\\?\$OwnedPath" 0 cleanup

  System::Call 'kernel32::GetFileSize(p r0, *i .r9) i.r6'
  StrCmp $9 "0" 0 cleanup
  IntCmp $6 1 size_ok cleanup check_max
check_max:
  IntCmp $6 ${OWNED_MAX_FILE_BYTES} size_ok size_ok cleanup ; Existing payload files are below 64 MiB.
size_ok:
  System::Call 'bcrypt::BCryptOpenAlgorithmProvider(*p .r8, w "SHA256", p 0, i 0) i.r7'
  StrCmp $7 "0" 0 cleanup
  StrCpy $4 $8
  ; Let this provider own its hash state until BCryptDestroyHash.
  System::Call 'bcrypt::BCryptCreateHash(p r4, *p .r8, p 0, i 0, p 0, i 0, i 0) i.r7'
  StrCmp $7 "0" 0 cleanup
  StrCpy $2 $8
  System::Alloc 32
  Pop $5
  StrCmp $5 "0" cleanup

  ; Synchronous read failures return normally to cleanup. Keep the same
  ; checked file handle for hashing and any later permitted disposition.
  StrCpy $3 $6
read_chunk:
  StrCpy $8 "65536"
  IntCmp $3 $8 read_now use_remaining read_now
use_remaining:
  StrCpy $8 $3
read_now:
  System::Call 'kernel32::ReadFile(p r0, p r1, i r8, *i .r9, p 0) i.r7'
  StrCmp $7 "0" cleanup
  StrCmp $9 $8 0 cleanup
  System::Call 'bcrypt::BCryptHashData(p r2, p r1, i r9, i 0) i.r7'
  StrCmp $7 "0" 0 cleanup
  IntOp $3 $3 - $9
  IntCmp $3 0 verify_eof cleanup read_chunk
verify_eof:
  ; A synchronous local-disk EOF returns success with zero bytes.
  System::Call 'kernel32::ReadFile(p r0, p r1, i 1, *i .r9, p 0) i.r7'
  StrCmp $7 "0" cleanup
  StrCmp $9 "0" 0 cleanup
  System::Call 'kernel32::GetFileSize(p r0, *i .r9) i.r8'
  StrCmp $9 "0" 0 cleanup
  StrCmp $8 $6 0 cleanup
  System::Call 'bcrypt::BCryptFinishHash(p r2, p r5, i 32, i 0) i.r7'
  StrCmp $7 "0" 0 cleanup
  System::Call 'crypt32::CryptBinaryToStringW(p r5, i 32, i 0x4000000c, w .r7, *i ${NSIS_MAX_STRLEN}) i.r8'
  StrCmp $8 "0" cleanup
  StrLen $8 $7
  StrCmp $8 "64" 0 cleanup
  StrCpy $OwnedActual $7

  ${If} $OwnedAction != "capture"
    StrCmp $OwnedActual $OwnedExpected 0 cleanup
  ${EndIf}
  ${If} $OwnedAction == "remove"
    System::Call 'kernel32::GetFinalPathNameByHandleW(p r0, w .r7, i ${NSIS_MAX_STRLEN}, i 0) i.r9'
    StrCmp $9 "0" cleanup
    IntCmp $9 ${NSIS_MAX_STRLEN} cleanup +1 cleanup
    StrCmp $7 "\\?\$OwnedPath" 0 cleanup
    ; FileDispositionInfo = 4, with a one-byte TRUE BOOLEAN.
    System::Call 'kernel32::SetFileInformationByHandle(p r0, i 4, *i 1, i 1) i.r7'
    StrCmp $7 "0" cleanup
  ${EndIf}
  StrCpy $OwnedResult "matched"

cleanup:
  ${If} $5 != 0
    System::Free $5
  ${EndIf}
  ${If} $2 != 0
    System::Call 'bcrypt::BCryptDestroyHash(p r2) i'
  ${EndIf}
  ${If} $4 != 0
    System::Call 'bcrypt::BCryptCloseAlgorithmProvider(p r4, i 0) i'
  ${EndIf}
  ${If} $1 != 0
    System::Free $1
  ${EndIf}
  ${If} $0 != -1
    System::Call 'kernel32::CloseHandle(p r0) i.r7'
    ${If} $7 == 0
      StrCpy $OwnedResult "blocked"
    ${EndIf}
  ${EndIf}
  ${If} $OwnedAction == "remove"
  ${AndIf} $OwnedResult == "matched"
    ; A disposition request alone does not guarantee that the name has
    ; disappeared yet (another permitted handle may still be closing).
    System::Call 'kernel32::GetFileAttributesW(w "$OwnedPath") i.r7 ?e'
    Pop $9
    ${If} $7 != -1
    ${OrIf} $9 != 2
      StrCpy $OwnedResult "blocked"
    ${EndIf}
  ${EndIf}
FunctionEnd
!macroend

!macro ProcessOwnedFile Basename Sha256
  StrCpy $OwnedPath "$INSTDIR\${Basename}"
  StrCpy $OwnedExpected "${Sha256}"
  Call un.CheckOwnedFile
  ${If} $OwnedResult != "matched"
  ${AndIf} $OwnedResult != "missing"
    StrCpy $Issue "Could not confirm ${Basename}: the installed bytes could not be verified, or cleanup is incomplete."
    Return
  ${EndIf}
!macroend
