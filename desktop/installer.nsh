; Let the phone reach the app, from the local network only, and add "Send to > Yeet".
!macro NSIS_HOOK_PREINSTALL
  ; Its helpers would keep their files from being replaced.
  nsExec::Exec `powershell.exe -NoProfile -NonInteractive -Command "Get-Process YeetCalls -EA 0 | Stop-Process -Force"`
  Pop $0
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; Only where call sound was switched on before: every version has its own certificate, so the old one makes room for the new one.
  nsExec::Exec 'certutil.exe -store TrustedPeople "Yeet calls"'
  Pop $0
  ${If} $0 == 0
    nsExec::Exec 'certutil.exe -delstore TrustedPeople "Yeet calls"'
    Pop $0
    nsExec::Exec 'certutil.exe -f -addstore TrustedPeople "$INSTDIR\calls\YeetCalls.cer"'
    Pop $0
  ${EndIf}
  nsExec::Exec 'netsh advfirewall firewall delete rule name="Yeet"'
  Pop $0
  nsExec::Exec 'netsh advfirewall firewall add rule name="Yeet" dir=in action=allow program="$INSTDIR\Yeet.exe" profile=any remoteip=localsubnet'
  Pop $0
  SetShellVarContext current
  CreateShortcut "$SENDTO\Yeet.lnk" "$INSTDIR\Yeet.exe"
  SetShellVarContext all
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  nsExec::Exec `powershell.exe -NoProfile -NonInteractive -Command "Get-Process YeetCalls -EA 0 | Stop-Process -Force"`
  Pop $0
  nsExec::Exec '"$INSTDIR\YeetCalls.exe" remove'
  Pop $0
  nsExec::Exec 'certutil.exe -delstore TrustedPeople "Yeet calls"'
  Pop $0
  nsExec::Exec 'netsh advfirewall firewall delete rule name="Yeet"'
  Pop $0
  SetShellVarContext current
  RMDir /r "$APPDATA\app.carry.sync\scrcpy"
  Delete "$SENDTO\Yeet.lnk"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Yeet"
  SetShellVarContext all
!macroend
