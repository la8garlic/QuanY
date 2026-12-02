; 仅在完全卸载（而非覆盖升级）且注册表指向当前安装目录时，清理泉涌写入的用户级启动项和 TXT 关联。
!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    ClearErrors
    ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "QuanY"
    ${IfNot} ${Errors}
      ${If} $0 == "$\"$INSTDIR\${MAINBINARYNAME}.exe$\" --background"
        DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "QuanY"
        DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run" "QuanY"
      ${EndIf}
    ${EndIf}

    ClearErrors
    ReadRegStr $0 HKCU "Software\Classes\QuanY.Text\shell\open\command" ""
    ${IfNot} ${Errors}
      ${If} $0 == "$\"$INSTDIR\${MAINBINARYNAME}.exe$\" $\"%1$\""
        DeleteRegKey HKCU "Software\Classes\QuanY.Text"
        DeleteRegKey HKCU "Software\QuanY"
        DeleteRegValue HKCU "Software\RegisteredApplications" "泉涌 QuanY"
        DeleteRegValue HKCU "Software\Classes\.txt\OpenWithProgids" "QuanY.Text"
        System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0x1000, p 0, p 0)'
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend
