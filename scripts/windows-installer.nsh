; Never install over the library, including an old manually selected directory.
!macro NSIS_HOOK_PREINSTALL
  !ifdef YDM_ACCEPTANCE
    !insertmacro YDM_CHECK_SANDBOX
  !endif
  StrCmp "$INSTDIR" "$LOCALAPPDATA\YDM" ydm_data_path
  IfFileExists "$INSTDIR\ydm.db" ydm_data_path
  IfFileExists "$INSTDIR\settings.json" ydm_data_path ydm_path_ok
  ydm_data_path:
    MessageBox MB_OK|MB_ICONSTOP "Choose an installation folder outside the YDM data directory." /SD IDOK
    Abort
  ydm_path_ok:
!macroend

; Upgrades reuse this host path. On a full uninstall, remove only registrations
; that still refer to this installation. Leave all user data alone.
!macro NSIS_HOOK_PREUNINSTALL
  !ifdef YDM_ACCEPTANCE
    !insertmacro YDM_CHECK_SANDBOX
  !else
    ${If} $UpdateMode <> 1
      IfFileExists "$INSTDIR\ydm-native-host.exe" 0 +2
        ExecWait '"$INSTDIR\ydm-native-host.exe" --uninstall'
    ${EndIf}
  !endif
!macroend
