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

; The app writes both again at every start, so an update that runs this
; loses nothing.
!define EXPLORER_CLSID "Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}"

!macro NSIS_HOOK_POSTUNINSTALL
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "FolderAI"
  ; Gives Win+E back to File Explorer, unless another program has it now.
  Push $0
  ReadRegStr $0 HKCU "${EXPLORER_CLSID}\shell\opennewwindow\command" "FolderAI"
  ${If} $0 == "1"
    DeleteRegKey HKCU "${EXPLORER_CLSID}\shell\opennewwindow"
    DeleteRegKey /ifempty HKCU "${EXPLORER_CLSID}\shell"
    DeleteRegKey /ifempty HKCU "${EXPLORER_CLSID}"
  ${EndIf}
  Pop $0
!macroend
