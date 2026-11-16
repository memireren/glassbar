; GlassBar installer hooks.
; Goal: the Windows taskbar must always come back, however the app is
; updated or removed.

!macro GLASSBAR_STOP_AND_RESTORE
  ; Stop the dock, then put the taskbar back exactly as it was before GlassBar.
  nsExec::Exec 'taskkill /F /IM glassbar.exe'
  Pop $0
  Sleep 600
  ExecWait '"$INSTDIR\glassbar.exe" --restore'
!macroend

!macro NSIS_HOOK_PREINSTALL
  ; Installing over an existing copy: do not leave the taskbar hidden while
  ; the files are being replaced.
  ${If} ${FileExists} "$INSTDIR\glassbar.exe"
    !insertmacro GLASSBAR_STOP_AND_RESTORE
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; Safety shortcut: brings the Windows taskbar back even if GlassBar crashed.
  CreateShortcut "$SMPROGRAMS\GlassBar - Restore Windows Taskbar.lnk" "$INSTDIR\glassbar.exe" "--restore"
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro GLASSBAR_STOP_AND_RESTORE
  ; Keep the user's "start with Windows" choice when this is only an update.
  ${If} $UpdateMode <> 1
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "GlassBar"
    Delete "$SMPROGRAMS\GlassBar - Restore Windows Taskbar.lnk"
  ${EndIf}
!macroend
