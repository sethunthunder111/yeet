; Let the phone reach the app, from the local network only, and add "Send to > Yeet".
!macro NSIS_HOOK_POSTINSTALL
  nsExec::Exec 'netsh advfirewall firewall delete rule name="Yeet"'
  Pop $0
  nsExec::Exec 'netsh advfirewall firewall add rule name="Yeet" dir=in action=allow program="$INSTDIR\Yeet.exe" profile=any remoteip=localsubnet'
  Pop $0
  SetShellVarContext current
  CreateShortcut "$SENDTO\Yeet.lnk" "$INSTDIR\Yeet.exe"
  SetShellVarContext all
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  nsExec::Exec 'netsh advfirewall firewall delete rule name="Yeet"'
  Pop $0
  SetShellVarContext current
  Delete "$SENDTO\Yeet.lnk"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Yeet"
  SetShellVarContext all
!macroend
