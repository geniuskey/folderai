; Windows keeps the icons of the shortcuts, pinned taskbar ones included, by
; the path of the program. An update at the same path would go on showing the
; old icon, so the shell is told to read it again. Tauri does this only for
; apps with file associations.
!macro NSIS_HOOK_POSTINSTALL
  Push $0
  ; SHCNE_ASSOCCHANGED, SHCNF_FLUSH
  System::Call "shell32::SHChangeNotify(i 0x08000000, i 0x1000, p 0, p 0)"
  ; Refreshes the icon cache. The installer is 32-bit, so the 64-bit tool is
  ; reached through Sysnative; on 32-bit Windows that path does not exist.
  nsExec::Exec '"$WINDIR\Sysnative\ie4uinit.exe" -show'
  Pop $0
  ${If} $0 == "error"
    nsExec::Exec '"$SYSDIR\ie4uinit.exe" -show'
    Pop $0
  ${EndIf}
  Pop $0
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "FolderAI"
!macroend
