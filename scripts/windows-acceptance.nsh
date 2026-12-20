; Included only by windows_acceptance.py. Keep the production data guard.
!define YDM_ACCEPTANCE
!macro YDM_CHECK_SANDBOX
  IfSilent +2 0
    Abort
  StrCpy $R0 "${BUNDLEID}" 19
  StrCmp $R0 "app.ydm.acceptance." +2 0
    Abort
  ReadEnvStr $R0 "YDM_NSIS_ID"
  StrCmp $R0 "${BUNDLEID}" +2 0
    Abort
  ReadEnvStr $R0 "YDM_NSIS_PATH"
  StrCmp $R0 "$INSTDIR" +2 0
    Abort
!macroend

!include "${__FILEDIR__}/windows-installer.nsh"

; Tauri normally keeps the install location. Clear only the disposable
; product's own values. Do not request /DELETEAPPDATA or run the native host.
!macro NSIS_HOOK_POSTUNINSTALL
  DeleteRegValue SHCTX "${MANUPRODUCTKEY}" ""
  DeleteRegValue HKCU "${MANUPRODUCTKEY}" "Installer Language"
  DeleteRegKey /ifempty SHCTX "${MANUPRODUCTKEY}"
  DeleteRegKey /ifempty SHCTX "${MANUKEY}"
!macroend
