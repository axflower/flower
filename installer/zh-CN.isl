; Flower-owned simplified Chinese overlay. Untranslated system errors use English.
[LangOptions]
LanguageName=简体中文
LanguageID=$0804
LanguageCodePage=0

[Messages]
SetupAppTitle=安装
SetupWindowTitle=安装 - %1
UninstallAppTitle=卸载
UninstallAppFullTitle=卸载 %1
InformationTitle=提示
ConfirmTitle=确认
ErrorTitle=错误
SetupLdrStartupMessage=即将安装 %1，是否继续？
SetupAlreadyRunning=安装程序已经在运行
WindowsVersionNotSupported=此程序不支持当前 Windows 版本
AdminPrivilegesRequired=安装 Flower 需要管理员权限
ExitSetupTitle=退出安装
ExitSetupMessage=安装尚未完成。现在退出将无法完成安装。%n%n确定退出？
ButtonBack=< 上一步(&B)
ButtonNext=下一步(&N) >
ButtonInstall=安装(&I)
ButtonOK=确定
ButtonCancel=取消
ButtonYes=是(&Y)
ButtonNo=否(&N)
ButtonFinish=完成(&F)
SelectLanguageTitle=选择安装语言
SelectLanguageLabel=请选择安装向导使用的语言
ClickNext=单击“下一步”继续，或单击“取消”退出
WelcomeLabel1=欢迎使用 [name] 安装向导
WelcomeLabel2=本向导将在计算机上安装 [name/ver]。%n%n请先保存工作并退出加载过 Flower 的应用
WizardLicense=许可协议
LicenseLabel=请阅读以下许可信息
LicenseLabel3=继续前请阅读并接受许可条款。完整的 MIT 和 Apache-2.0 正文随程序安装
LicenseAccepted=我接受协议(&A)
LicenseNotAccepted=我不接受协议(&D)
WizardInfoBefore=测试版重要说明
InfoBeforeLabel=请在继续前阅读已知限制和安全安装步骤
InfoBeforeClickLabel=确认了解这些信息后，单击“下一步”
WizardReady=准备安装
ReadyLabel1=即将开始安装 Flower
ReadyLabel2a=单击“安装”继续，或单击“上一步”查看信息
WizardPreparing=安装前检查
PreparingDesc=正在检查 Flower 安装条件
CannotContinue=无法继续。请单击“取消”退出并处理上述问题
WizardInstalling=正在安装
InstallingLabel=正在安装 Flower，请稍候
FinishedHeadingLabel=Flower 安装流程结束
FinishedLabel=文件已安装。请查看下方注册状态和当前用户启用步骤
FinishedLabelNoIcons=文件已安装。请查看下方注册状态
ClickFinish=单击“完成”退出安装向导

; 目录选择页与浏览对话框（“新建文件夹”按钮在浏览对话框内）
WizardSelectDir=选择目标位置
SelectDirDesc=Flower 应安装到哪里？
SelectDirLabel3=安装程序将把 [name] 安装到下面的文件夹
SelectDirBrowseLabel=要继续，请单击“下一步”。如果要选择其他文件夹，请单击“浏览…”，在打开的文件夹对话框中可以新建目录
DiskSpaceMBLabel=至少需要 [mb] MB 可用磁盘空间
DiskSpaceGBLabel=至少需要 [gb] GB 可用磁盘空间
CannotInstallToNetworkDrive=安装程序不能安装到网络驱动器
CannotInstallToUNCPath=安装程序不能安装到 UNC 路径
InvalidPath=必须输入带盘符的完整路径，例如：%n%nC:\APP%n%n或形如 %n%n\\server\share 的 UNC 路径
InvalidDrive=所选驱动器或 UNC 共享不存在或无法访问。请选择其他位置
DirNameTooLong=文件夹名称或路径太长
InvalidDirName=文件夹名称无效
BadDirName32=文件夹名称不能包含下列字符：%n%n%1
DirExistsTitle=文件夹已存在
DirExists=文件夹：%n%n%1%n%n已经存在。仍要安装到该文件夹吗？
DirDoesntExistTitle=文件夹不存在
DirDoesntExist=文件夹：%n%n%1%n%n不存在。要创建该文件夹吗？
DiskSpaceWarningTitle=磁盘空间不足
DiskSpaceWarning=安装至少需要 %1 KB 可用空间，但所选驱动器只有 %2 KB 可用。%n%n仍要继续吗？
ErrorCreatingDir=安装程序无法创建文件夹“%1”
ButtonBrowse=浏览(&B)...
ButtonNewFolder=新建文件夹(&N)
ButtonWizardBrowse=浏览(&R)...
BrowseDialogTitle=浏览文件夹
BrowseDialogLabel=在下面的列表中选择一个文件夹，然后单击“确定”
NewFolderName=新建文件夹

; 准备页与安装过程
ReadyMemoDir=目标位置：
ReadyMemoType=安装类型：
ReadyMemoComponents=已选组件：
ReadyMemoGroup=开始菜单文件夹：
ReadyMemoTasks=附加任务：
SetupAppRunningError=安装程序检测到 %1 正在运行。%n%n请立即关闭它的所有实例，然后单击“确定”继续，或单击“取消”退出
StatusCreateDirs=正在创建目录...
StatusExtractFiles=正在解压文件...
StatusCreateIcons=正在创建快捷方式...
StatusCreateRegistryEntries=正在写入注册表项...
StatusSavingUninstall=正在保存卸载信息...
StatusRunProgram=正在完成安装...

; 需要重启电脑的面板
FinishedRestartLabel=要完成 [name] 的安装，需要重新启动计算机。是否立即重启？
FinishedRestartMessage=要完成 [name] 的安装，需要重新启动计算机。%n%n是否立即重启？
YesRadio=是，立即重新启动计算机(&Y)
NoRadio=否，稍后自行重新启动计算机(&N)
ErrorRestartingComputer=安装程序无法重新启动计算机，请手动重启

; 卸载阶段
ConfirmUninstall=确定要完全移除 %1 及其所有组件吗？
UninstallOnlyOnWin64=此安装只能在 64 位 Windows 上卸载
OnlyAdminCanUninstall=此安装只能由具有管理员权限的用户卸载
UninstallNotFound=文件“%1”不存在，无法卸载
UninstallOpenError=无法打开文件“%1”，无法卸载
UninstallUnsupportedVer=卸载日志文件“%1”的格式不被当前版本的卸载程序识别，无法卸载
UninstallUnknownEntry=卸载日志中出现未知条目（%1）
UninstallDataCorrupted=“%1”文件已损坏，无法卸载
UninstallAppRunningError=卸载程序检测到 %1 正在运行。%n%n请立即关闭它的所有实例，然后单击“确定”继续，或单击“取消”退出
UninstallStatusLabel=请稍候，正在从计算机中移除 %1
UninstalledAll=%1 已成功从计算机中移除
UninstalledMost=%1 卸载完成。%n%n有些项目未能移除，可以手动删除
UninstalledAndNeedsRestart=要完成 %1 的卸载，必须重新启动计算机。%n%n是否立即重启？
WizardUninstalling=卸载状态
StatusUninstalling=正在卸载 %1...
ConfirmDeleteSharedFileTitle=删除共享文件？
ConfirmDeleteSharedFile2=系统显示下面的共享文件已不再被任何程序使用。是否让卸载程序删除它？%n%n如果有程序仍在使用该文件而它被删除，这些程序可能无法正常工作。如果不确定，请选择“否”。把该文件保留在系统中不会有任何危害
SharedFileNameLabel=文件名：
SharedFileLocationLabel=位置：
