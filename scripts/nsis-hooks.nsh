!define QUANY_PATH_SCRIPT "${__FILEDIR__}\user-path.ps1"

!macro QuanYUserPath Action
  InitPluginsDir
  File "/oname=$PLUGINSDIR\quany-user-path.ps1" "${QUANY_PATH_SCRIPT}"
  nsExec::ExecToLog '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\quany-user-path.ps1" -Bin "$INSTDIR\bin" -Action "${Action}"'
  Pop $0
  ${If} $0 == "0"
    System::Call 'user32::SendMessageTimeoutW(p 0xffff, i 0x001a, p 0, w "Environment", i 2, i 5000, *p .r1) p.r1'
  ${Else}
    DetailPrint "QuanY could not update the user PATH ($0)."
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  !insertmacro QuanYUserPath "install"
!macroend

!macro QuanYRemoveAssociation ProgId Extension
  ClearErrors
  ReadRegStr $0 HKCU "Software\Classes\${ProgId}\shell\open\command" ""
  ${IfNot} ${Errors}
    ${If} $0 == "$\"$INSTDIR\${MAINBINARYNAME}.exe$\" $\"%1$\""
      DeleteRegKey HKCU "Software\Classes\${ProgId}"
      DeleteRegValue HKCU "Software\Classes\${Extension}\OpenWithProgids" "${ProgId}"
      StrCpy $1 1
    ${EndIf}
  ${EndIf}
!macroend

; 仅在完全卸载（而非覆盖升级）且注册表指向当前安装目录时，清理泉涌写入的用户级启动项和文档关联。
!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    !insertmacro QuanYUserPath "uninstall"
    ClearErrors
    ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "QuanY"
    ${IfNot} ${Errors}
      ${If} $0 == "$\"$INSTDIR\${MAINBINARYNAME}.exe$\" --background"
        DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "QuanY"
        DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run" "QuanY"
      ${EndIf}
    ${EndIf}

    StrCpy $1 0
    !insertmacro QuanYRemoveAssociation "QuanY.Text" ".txt"
    !insertmacro QuanYRemoveAssociation "QuanY.Markdown" ".md"
    ${If} $1 == 1
      DeleteRegKey HKCU "Software\QuanY"
      DeleteRegValue HKCU "Software\RegisteredApplications" "泉涌 QuanY"
      DeleteRegValue HKCU "Software\Classes\.md\OpenWithProgids" "QuanY.Text"
      System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0x1000, p 0, p 0)'
    ${EndIf}
  ${EndIf}
!macroend
