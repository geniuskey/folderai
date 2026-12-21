; Running a newer setup over an installed FolderAI updates it in place.
; Tauri's installer would first ask whether to uninstall the old version, with
; uninstalling picked, which also takes its shortcuts and startup entry away.
; So once the user goes on from the welcome page, an update runs
; as the app's own updater runs it (/P /UPDATE): the questions are skipped and
; the files go where the old ones are. The finish page is still shown.
;
; Hooks are included before Tauri declares its variables, so the functions that
; use them are defined in NSIS_HOOK_PREFINISHPAGE below. These two defines go
; to the first page declared after this file, the welcome page.
!define MUI_PAGE_CUSTOMFUNCTION_SHOW FolderAIWelcomeShow
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE FolderAIWelcomeLeave

; 1 while the welcome page has made an update passive.
Var FolderAIUpdating

!macro NSIS_HOOK_PREFINISHPAGE
  ; Sets $0 to 1 if an older FolderAI is installed, and still there. $INSTDIR
  ; is where it is, as .onInit read it.
  Function FolderAIIsUpdate
    Push $1
    StrCpy $0 0
    ReadRegStr $1 SHCTX "${UNINSTKEY}" "DisplayVersion"
    ${If} $1 != ""
    ${AndIf} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
      nsis_tauri_utils::SemverCompare "${VERSION}" $1
      Pop $1
      ${IfThen} $1 = 1 ${|} StrCpy $0 1 ${|}
    ${EndIf}
    Pop $1
  FunctionEnd

  Function FolderAIWelcomeShow
    Push $0
    Call FolderAIIsUpdate
    ${If} $0 = 1
      GetDlgItem $0 $HWNDPARENT 1
      ${If} $LANGUAGE = 1042
        SendMessage $0 ${WM_SETTEXT} 0 "STR:업데이트(&U)"
      ${Else}
        SendMessage $0 ${WM_SETTEXT} 0 "STR:&Update"
      ${EndIf}
    ${EndIf}
    Pop $0
  FunctionEnd

  Function FolderAIWelcomeLeave
    Push $0
    Call FolderAIIsUpdate
    ${If} $0 = 1
      StrCpy $PassiveMode 1
      StrCpy $UpdateMode 1
      StrCpy $FolderAIUpdating 1
    ${EndIf}
    Pop $0
  FunctionEnd

  ; An update keeps the shortcuts as the user left them, so the finish page's
  ; "create desktop shortcut" would do nothing.
  Function FolderAIFinishShow
    ${If} $FolderAIUpdating = 1
      ShowWindow $mui.FinishPage.ShowReadme ${SW_HIDE}
    ${EndIf}
  FunctionEnd
  !define MUI_PAGE_CUSTOMFUNCTION_SHOW FolderAIFinishShow
!macroend

; Passive only until here: a running FolderAI is closed after asking, and the
; finish page is shown as for any install.
!macro NSIS_HOOK_PREINSTALL
  ${If} $FolderAIUpdating = 1
    StrCpy $PassiveMode 0
  ${EndIf}
!macroend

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
