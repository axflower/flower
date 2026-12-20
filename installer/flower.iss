#ifndef AppVersion
  #error AppVersion is required
#endif
#ifndef BuildId
  #error BuildId is required
#endif
#ifndef FileVersion
  #error FileVersion is required
#endif
#ifndef PackageDir
  #error PackageDir is required
#endif
#ifndef FilesInclude
  #error FilesInclude is required
#endif
#ifndef OutputDir
  #error OutputDir is required
#endif
#ifndef ExpectedDllHash
  #error ExpectedDllHash is required
#endif
#ifndef ExpectedToolHash
  #error ExpectedToolHash is required
#endif
#ifndef ExpectedSettingsHash
  #error ExpectedSettingsHash is required
#endif
#ifndef EngineLicense
  #error EngineLicense is required
#endif

[Setup]
AppId={{1B8DAF2E-D5F7-49AC-A9BF-4713A0D57224}
AppName=Flower
AppVersion={#AppVersion}
VersionInfoVersion={#FileVersion}
VersionInfoTextVersion={#AppVersion}
VersionInfoProductName=Flower
VersionInfoDescription=Flower 测试版安装器
DefaultDirName={commonpf64}\Flower
DefaultGroupName=Flower
DisableDirPage=no
DirExistsWarning=no
UninstallFilesDir={app}
AllowUNCPath=no
DisableProgramGroupPage=yes
UsePreviousAppDir=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
MinVersion=10.0
OutputDir={#OutputDir}
OutputBaseFilename=flower-{#AppVersion}-windows-x64-setup
SetupIconFile=..\assets\flower.ico
UninstallDisplayIcon={app}\versions\{#BuildId}\flower-settings.exe
LicenseFile={#PackageDir}\LICENSE-MIT
InfoBeforeFile=notice.zh-CN.txt
Compression=lzma2
; Share the embedded lexicon across the adjacent native and WOW64 images.
LZMAUseSeparateProcess=yes
LZMADictionarySize=163840
SolidCompression=yes
WizardStyle=modern
DisableWelcomePage=no
CloseApplications=no
RestartApplications=no
AllowCancelDuringInstall=no
RestartIfNeededByRun=no
SetupLogging=yes

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "zh"; MessagesFile: "compiler:Default.isl,zh-CN.isl"

[Files]
Source: "{#PackageDir}\flower-register.exe"; DestName: "flower-path-check.exe"; Flags: dontcopy
#include FilesInclude
Source: "notice.zh-CN.txt"; DestDir: "{app}\versions\{#BuildId}"; DestName: "INSTALLER-README.txt"; Flags: ignoreversion uninsrestartdelete
Source: "{#EngineLicense}"; DestDir: "{app}\versions\{#BuildId}\licenses\installer"; DestName: "INNO-SETUP.txt"; AfterInstall: SwitchUpgrade; Flags: ignoreversion uninsrestartdelete

#ifdef ExpectedWowHash
[Registry]
; A single fixed action for AppContainer hosts. No arguments or URI substitutions.
Root: HKLM64; Subkey: "Software\Classes\flower-settings-3d5b7cb1"; ValueType: string; ValueData: "URL:Flower Settings"; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM64; Subkey: "Software\Classes\flower-settings-3d5b7cb1"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""; Flags: uninsdeletevalue
Root: HKLM64; Subkey: "Software\Classes\flower-settings-3d5b7cb1\shell"; Flags: uninsdeletekeyifempty
Root: HKLM64; Subkey: "Software\Classes\flower-settings-3d5b7cb1\shell\open"; Flags: uninsdeletekeyifempty
Root: HKLM64; Subkey: "Software\Classes\flower-settings-3d5b7cb1\shell\open\command"; ValueType: string; ValueData: """{app}\versions\{#BuildId}\flower-settings.exe"""; Flags: uninsdeletevalue uninsdeletekeyifempty
#endif

[InstallDelete]
Type: files; Name: "{commonprograms}\Flower\停用 Flower.lnk"
Type: files; Name: "{commonprograms}\Flower\关闭 Flower.lnk"
Type: files; Name: "{commonprograms}\Flower\关闭开机自启动.lnk"
Type: files; Name: "{commonprograms}\Flower\Flower 安装说明.lnk"

[Icons]
Name: "{commonprograms}\Flower\启动 Flower"; Filename: "{app}\versions\{#BuildId}\flower-register.exe"; Parameters: "enable"; IconFilename: "{app}\versions\{#BuildId}\flower-settings.exe"
Name: "{commonprograms}\Flower\Flower 设置"; Filename: "{app}\versions\{#BuildId}\flower-settings.exe"

[Run]
Filename: "{app}\versions\{#BuildId}\flower-settings.exe"; Parameters: "--start-input-method"; Description: "启动 Flower"; Flags: postinstall skipifsilent runasoriginaluser; Check: CanStartFlower
Filename: "{app}\versions\{#BuildId}\flower-settings.exe"; Parameters: "--set-default"; Description: "设置 Flower 为默认输入法"; Flags: postinstall skipifsilent runasoriginaluser; Check: CanStartFlower

[Code]
const
  FlowerClass = '{3D5B7CB1-96CB-4F44-A792-64304F6E7426}';
  ServerKey = 'Software\Classes\CLSID\{3D5B7CB1-96CB-4F44-A792-64304F6E7426}\InprocServer32';
  ProtocolKey = 'Software\Classes\flower-settings-3d5b7cb1\shell\open\command';
  ClassKey = 'Software\Classes\CLSID\{3D5B7CB1-96CB-4F44-A792-64304F6E7426}';
  TipKey = 'Software\Microsoft\CTF\TIP\{3D5B7CB1-96CB-4F44-A792-64304F6E7426}';
  KeyboardCategory = '{34745C63-B2F0-4784-8B67-5E12C8701A31}';
  UIElementCategory = '{49D2F9CF-1F5E-11D7-A6D3-00065B84435C}';
  ImmersiveCategory = '{13A016DF-560B-46CD-947A-4C3AF1E0E35D}';
  InstallerKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{1B8DAF2E-D5F7-49AC-A9BF-4713A0D57224}_is1';
var
  RegistrationFailed: Boolean;
  PathCheckerReady: Boolean;
  PreviousDir, OldNative, OldWow, NewNative, NewWow: String;
  SwitchPending: Boolean;
  UpdateFrom: String;
  StartupMigrationFailed: Boolean;

function CreateFileW(Name: String; Access, Share: LongWord; Security: LongWord;
  Creation, Attributes: LongWord; Template: THandle): THandle;
  external 'CreateFileW@kernel32.dll stdcall';
function CloseHandle(Handle: THandle): Boolean;
  external 'CloseHandle@kernel32.dll stdcall';
function GetFinalPathNameByHandleW(Handle: THandle; Buffer: String;
  BufferLength, Flags: LongWord): LongWord;
  external 'GetFinalPathNameByHandleW@kernel32.dll stdcall';
function CompareStringOrdinal(Left: String; LeftLength: Integer;
  Right: String; RightLength: Integer; IgnoreCase: Boolean): Integer;
  external 'CompareStringOrdinal@kernel32.dll stdcall';

function PayloadDir: String;
begin
  Result := ExpandConstant('{app}\versions\{#BuildId}');
end;

function PathChecker: String;
begin
  Result := ExpandConstant('{tmp}\flower-path-check.exe');
end;

procedure ExtractPathChecker;
begin
  if PathCheckerReady then Exit;
  ExtractTemporaryFile('flower-path-check.exe');
  PathCheckerReady := True;
end;

function SafeInstallPath(Name: String): Boolean;
var
  ExitCode: Integer;
begin
  Result := False;
  if not PathCheckerReady then Exit;
  if CompareText(GetSHA256OfFile(PathChecker), '{#ExpectedToolHash}') <> 0 then Exit;
  if Exec(PathChecker, 'check-install-path --path "' + Name + '"',
    ExpandConstant('{tmp}'), SW_HIDE, ewWaitUntilTerminated, ExitCode) then
    Result := ExitCode = 0;
end;

function PrepareInstallPath(Name: String): Boolean;
var
  ExitCode: Integer;
begin
  Result := False;
  if not PathCheckerReady then Exit;
  if CompareText(GetSHA256OfFile(PathChecker), '{#ExpectedToolHash}') <> 0 then Exit;
  if Exec(PathChecker, 'prepare-install-path --path "' + Name + '"',
    ExpandConstant('{tmp}'), SW_HIDE, ewWaitUntilTerminated, ExitCode) then
    Result := ExitCode = 0;
end;

function InstallRootAvailable(Name: String): Boolean;
var
  Entry: TFindRec;
begin
  if not DirExists(Name) then begin
    Result := not FileExists(Name);
    Exit;
  end;
  { Use a dedicated root so Inno cannot reuse an unrelated uninstall log. }
  Result := False;
  if not FindFirst(AddBackslash(Name) + '*', Entry) then Exit;
  try
    repeat
      if (Entry.Name <> '.') and (Entry.Name <> '..') then Exit;
    until not FindNext(Entry);
    Result := True;
  finally
    FindClose(Entry);
  end;
end;

function HasSubkeys(Key: String): Boolean;
var
  Names: TArrayOfString;
begin
  Result := False;
  if not RegKeyExists(HKLM64, Key) then Exit;
  if not RegGetSubkeyNames(HKLM64, Key, Names) then begin
    Result := True;
    Exit;
  end;
  Result := GetArrayLength(Names) > 0;
end;

function HasFlowerRegistration: Boolean;
var
  Languages: TArrayOfString;
  I: Integer;
begin
  Result := True;
  if RegKeyExists(HKLM64, ClassKey) then Exit;
#ifdef ExpectedWowHash
  if RegKeyExists(HKLM32, ClassKey) then Exit;
#endif
  if HasSubkeys(TipKey + '\Category\Item\' + FlowerClass) then Exit;
  if RegKeyExists(HKLM64, TipKey + '\Category\Category\' +
    KeyboardCategory + '\' + FlowerClass) then Exit;
  if RegKeyExists(HKLM64, TipKey + '\Category\Category\' +
    UIElementCategory + '\' + FlowerClass) then Exit;
  if RegKeyExists(HKLM64, TipKey + '\Category\Category\' +
    ImmersiveCategory + '\' + FlowerClass) then Exit;
  if RegKeyExists(HKLM64, TipKey + '\LanguageProfile') then begin
    if not RegGetSubkeyNames(HKLM64, TipKey + '\LanguageProfile', Languages) then Exit;
    for I := 0 to GetArrayLength(Languages) - 1 do
      if HasSubkeys(TipKey + '\LanguageProfile\' + Languages[I]) then Exit;
  end;
  Result := False;
end;

function CanonicalFile(Name: String): String;
var
  Handle: THandle;
  Buffer: String;
  Count: LongWord;
begin
  Result := '';
  Handle := CreateFileW(Name, $80000000, 7, 0, 3, 0, 0);
  if Handle = THandle(-1) then Exit;
  try
    SetLength(Buffer, 32768);
    Count := GetFinalPathNameByHandleW(Handle, Buffer, Length(Buffer), 0);
    if (Count > 0) and (Count < LongWord(Length(Buffer))) then begin
      SetLength(Buffer, Count);
      Result := Buffer;
    end;
  finally
    CloseHandle(Handle);
  end;
end;

function TrustedPayload: Boolean;
begin
  Result := False;
#ifdef ExpectedWowHash
  if not FileExists(PayloadDir + '\flower32.dll') then Exit;
  if CompareText(GetSHA256OfFile(PayloadDir + '\flower32.dll'), '{#ExpectedWowHash}') <> 0 then Exit;
#endif
  if not FileExists(PayloadDir + '\flower.dll') then Exit;
  if not FileExists(PayloadDir + '\flower-register.exe') then Exit;
  Result :=
    (CompareText(GetSHA256OfFile(PayloadDir + '\flower.dll'), '{#ExpectedDllHash}') = 0) and
    (CompareText(GetSHA256OfFile(PayloadDir + '\flower-register.exe'), '{#ExpectedToolHash}') = 0);
end;

#ifdef ExpectedWowHash
function OwnsWowRegistration: Boolean;
var
  Registered, Expected: String;
begin
  Result := False;
  if not RegQueryStringValue(HKLM32, ClassKey + '\InprocServer32', '', Registered) then Exit;
  Expected := CanonicalFile(PayloadDir + '\flower32.dll');
  Result := (Expected <> '') and (CompareStringOrdinal(Registered, -1, Expected, -1, True) = 2);
end;
#endif

function OwnedRegistrationComplete: Boolean;
var
  Registered, Expected, Description: String;
begin
  Result := False;
#ifdef ExpectedWowHash
  if not OwnsWowRegistration then Exit;
#endif
  if not RegQueryStringValue(HKLM64, ClassKey + '\InprocServer32', '', Registered) then Exit;
  Expected := CanonicalFile(PayloadDir + '\flower.dll');
  if (Expected = '') or (CompareStringOrdinal(Registered, -1, Expected, -1, True) <> 2) then Exit;
  if not RegQueryStringValue(HKLM64, TipKey +
    '\LanguageProfile\0x00000804\{6C7782F4-5F59-42CF-8C29-F9A8D46F1B72}',
    'Description', Description) then Exit;
  Result := (Description = 'Flower') and RegKeyExists(HKLM64,
    TipKey + '\Category\Category\' + KeyboardCategory + '\' + FlowerClass) and
    RegKeyExists(HKLM64, TipKey + '\Category\Category\' + UIElementCategory + '\' + FlowerClass) and
    RegKeyExists(HKLM64, TipKey + '\Category\Category\' + ImmersiveCategory + '\' + FlowerClass);
end;

function MatchesValue(View: Integer; Key, Name, Expected: String): Boolean;
var
  Actual: String;
begin
  Result := RegQueryStringValue(View, Key, Name, Actual) and
    (CompareStringOrdinal(Actual, -1, Expected, -1, True) = 2);
end;

function OwnedServer(View: Integer; Expected: String): Boolean;
var
  Names: TArrayOfString;
begin
  Result := (Expected <> '') and MatchesValue(View, ClassKey, '', 'Flower') and
    MatchesValue(View, ServerKey, '', Expected) and
    MatchesValue(View, ServerKey, 'ThreadingModel', 'Apartment') and
    RegGetValueNames(View, ClassKey, Names) and (GetArrayLength(Names) = 1) and
    RegGetSubkeyNames(View, ClassKey, Names) and (GetArrayLength(Names) = 1) and
    RegGetValueNames(View, ServerKey, Names) and (GetArrayLength(Names) = 2) and
    RegGetSubkeyNames(View, ServerKey, Names) and (GetArrayLength(Names) = 0);
end;

function PreviousInstallation(Root: String): String;
#ifdef ExpectedWowHash
var
  Ver, Registered, Dir, Build: String;
  I: Integer;
  OldVersion, NewVersion: Int64;
#endif
begin
  Result := '';
#ifdef ExpectedWowHash
  if not MatchesValue(HKLM64, InstallerKey, 'Inno Setup: App Path', Root) or
     not MatchesValue(HKLM64, InstallerKey, 'UninstallString', '"' + Root + '\unins000.exe"') or
     not RegQueryStringValue(HKLM64, InstallerKey, 'DisplayVersion', Ver) or
     not RegQueryStringValue(HKLM64, ServerKey, '', Registered) then Exit;
  if not StrToVersion(Ver, OldVersion) or not StrToVersion('{#AppVersion}', NewVersion) or
     (ComparePackedVersion(OldVersion, NewVersion) >= 0) then Exit;
  Build := ExtractFileName(ExtractFileDir(Registered));
  if (Length(Build) <> Length(Ver) + 13) or (Copy(Build, 1, Length(Ver)+1) <> Ver + '-') then Exit;
  for I := Length(Ver)+2 to Length(Build) do
    if Pos(Build[I], '0123456789abcdef') = 0 then Exit;
  Dir := Root + '\versions\' + Build;
  if not SafeInstallPath(Root) or not SafeInstallPath(Dir) or
     not FileExists(Root + '\unins000.exe') or not FileExists(Root + '\unins000.dat') or
     not FileExists(Dir + '\flower-register.exe') or not FileExists(Dir + '\flower-settings.exe') or
     not MatchesValue(HKLM64, ProtocolKey, '', '"' + Dir + '\flower-settings.exe"') or
     not OwnedServer(HKLM64, CanonicalFile(Dir + '\flower.dll')) or
     not OwnedServer(HKLM32, CanonicalFile(Dir + '\flower32.dll')) then Exit;
  if not MatchesValue(HKLM64, TipKey + '\LanguageProfile\0x00000804\{6C7782F4-5F59-42CF-8C29-F9A8D46F1B72}', 'Description', 'Flower') or
     not RegKeyExists(HKLM64, TipKey + '\Category\Category\' + KeyboardCategory + '\' + FlowerClass) or
     not RegKeyExists(HKLM64, TipKey + '\Category\Category\' + UIElementCategory + '\' + FlowerClass) or
     not RegKeyExists(HKLM64, TipKey + '\Category\Category\' + ImmersiveCategory + '\' + FlowerClass) then Exit;
  Result := Dir;
#endif
end;

procedure RestoreValue(View: Integer; Key, Written, Original: String);
begin
  if MatchesValue(View, Key, '', Written) then
    if not RegWriteStringValue(View, Key, '', Original) then
      MsgBox('无法恢复旧版本注册，请保留安装日志并修复安装。', mbError, MB_OK);
end;

procedure DeinitializeSetup;
begin
  if not SwitchPending then Exit;
  RestoreValue(HKLM32, ServerKey, NewWow, OldWow);
  RestoreValue(HKLM64, ServerKey, NewNative, OldNative);
  RestoreValue(HKLM64, ProtocolKey, '"' + PayloadDir + '\flower-settings.exe"', '"' + PreviousDir + '\flower-settings.exe"');
end;

{ Last file callback, before Inno commits. Never unregister a live profile or run old code. }
procedure SwitchUpgrade;
begin
  if PreviousDir = '' then Exit;
  if (PreviousInstallation(ExpandConstant('{app}')) <> PreviousDir) or
     not SafeInstallPath(PayloadDir) or not TrustedPayload or
     (CompareText(GetSHA256OfFile(PayloadDir + '\flower-settings.exe'), '{#ExpectedSettingsHash}') <> 0) then
    RaiseException('升级载荷或已有安装复检失败。');
  OldNative := CanonicalFile(PreviousDir + '\flower.dll');
  OldWow := CanonicalFile(PreviousDir + '\flower32.dll');
  NewNative := CanonicalFile(PayloadDir + '\flower.dll');
  NewWow := CanonicalFile(PayloadDir + '\flower32.dll');
  if (NewNative = '') or (NewWow = '') then RaiseException('无法定位升级文件。');
  SwitchPending := True;
  if not OwnedServer(HKLM64, OldNative) or not RegWriteStringValue(HKLM64, ServerKey, '', NewNative) or
     not OwnedServer(HKLM32, OldWow) or not RegWriteStringValue(HKLM32, ServerKey, '', NewWow) or
     not OwnedRegistrationComplete then RaiseException('无法切换 Flower 双架构注册。');
end;

function CanStartFlowerPayload: Boolean;
begin
  Result := False;
  if RegistrationFailed then Exit;
  if not SafeInstallPath(ExpandConstant('{app}')) then Exit;
  if not TrustedPayload then Exit;
  if not OwnedRegistrationComplete then Exit;
  if not FileExists(PayloadDir + '\flower-settings.exe') then Exit;
  Result := CompareText(GetSHA256OfFile(PayloadDir + '\flower-settings.exe'),
    '{#ExpectedSettingsHash}') = 0;
end;

function CanStartFlower: Boolean;
begin
  Result := (PreviousDir = '') and CanStartFlowerPayload;
end;

function InitializeSetup: Boolean;
begin
  RegistrationFailed := True;
  UpdateFrom := ExpandConstant('{param:FLOWERUPDATE|}');
  Result := WizardSilent = (UpdateFrom <> '');
  if not Result then
    SuppressibleMsgBox('首次安装请使用交互向导，自动更新请从 Flower 设置启动。', mbError, MB_OK, IDOK);
end;

function ShouldSkipPage(PageID: Integer): Boolean;
begin
  Result := False;
  { Older clients launch without arguments. Keep the Ready confirmation. }
  if WizardSilent or not RegKeyExists(HKLM64, InstallerKey) then Exit;
  if (PageID = wpWelcome) or (PageID = wpLicense) or (PageID = wpInfoBefore) or
     (PageID = wpSelectDir) then begin
    ExtractPathChecker;
    Result := PreviousInstallation(WizardDirValue) <> '';
  end;
end;

function NextButtonClick(CurPageID: Integer): Boolean;
begin
  Result := True;
  if CurPageID <> wpSelectDir then Exit;
  ExtractPathChecker;
  Result := SafeInstallPath(WizardDirValue);
  if not Result then
    MsgBox('此目录不能作为 Flower 安装位置：必须是本地固定磁盘上的普通目录，不能是盘符根目录、Windows 系统目录、符号链接/联接或 SUBST/网络映射路径，且需为新目录或空目录，例如 D:\Software\Flower。安装器不会修改已有目录权限。',
      mbError, MB_OK)
  else if not InstallRootAvailable(WizardDirValue) and (PreviousInstallation(WizardDirValue) = '') then begin
    Result := False;
    MsgBox('请选择完整的较旧 Flower 安装目录，或为首次安装选择新目录或空目录。', mbError, MB_OK);
  end;
end;

function HasNativeRuntime: Boolean;
var
  Previous: Boolean;
begin
  Previous := EnableFsRedirection(False);
  try
    Result := FileExists(ExpandConstant('{sys}\vcruntime140.dll'));
  finally
    EnableFsRedirection(Previous);
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Root: String;
begin
  Result := '';
  Root := ExpandConstant('{app}');
  ExtractPathChecker;
  PreviousDir := PreviousInstallation(Root);
  if WizardSilent and ((PreviousDir = '') or (ExtractFileName(PreviousDir) <> UpdateFrom)) then begin
    Result := '原安装目录、版本或注册已变化，已取消自动更新。';
    Exit;
  end;
  if PreviousDir <> '' then begin
    if DirExists(PayloadDir) or FileExists(PayloadDir) then Result := '新版本目录已存在，无法安全升级。';
  end else begin
#ifdef ExpectedWowHash
  if RegKeyExists(HKLM64, 'Software\Classes\flower-settings-3d5b7cb1') then begin
    Result := '已发现 Flower 设置协议，请先卸载旧版本。';
    Exit;
  end;
#endif
  if HasFlowerRegistration or RegKeyExists(HKLM64, InstallerKey) then
    Result := '请使用原安装目录升级。版本相同、降级或注册不完整时，请先停用并卸载旧版本。'
  else if not InstallRootAvailable(Root) then
    Result := '目标位置已被占用。请为 Flower 选择新目录或空目录。';
  end;
  if not HasNativeRuntime then
    Result := '请先安装 Microsoft Visual C++ v14 x64 运行库。本离线安装器不会下载它。';
  if Result <> '' then Exit;
  ExtractPathChecker;
  if not PrepareInstallPath(Root) then
    Result := '无法创建安装目录。请确认所选路径可写且未被其他程序占用；安装器不会修改已有目录权限。'
  else if not SafeInstallPath(Root) or not SafeInstallPath(PayloadDir) then
    Result := '安装目录复检未通过：路径结构不受支持或实际无法访问。请返回目录页重新选择；安装器不会修改已有目录权限。';
end;

{ Completion no longer offers a startup checkbox: a first install enables the
  startup entry for the original (non-elevated) user. Upgrades keep migrating
  whatever the user had chosen. Failures only reach the install log. }
procedure EnableStartupForOriginalUser;
var
  ExitCode: Integer;
begin
  if not CanStartFlowerPayload then begin
    Log('Flower startup entry skipped: installed payload is not runnable.');
    Exit;
  end;
  if ExecAsOriginalUser(PayloadDir + '\flower-settings.exe', '--enable-startup',
    PayloadDir, SW_HIDE, ewWaitUntilTerminated, ExitCode) then
    Log('Flower enable-startup exit code: ' + IntToStr(ExitCode))
  else
    Log('Flower enable-startup could not be started.');
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ExitCode: Integer;
begin
  if CurStep <> ssPostInstall then Exit;
  RegistrationFailed := True;
  if SafeInstallPath(ExpandConstant('{app}')) and TrustedPayload then begin
    if PreviousDir <> '' then begin
      RegistrationFailed := not SwitchPending or not OwnedRegistrationComplete or
        not MatchesValue(HKLM64, ProtocolKey, '', '"' + PayloadDir + '\flower-settings.exe"');
      if not RegistrationFailed and CanStartFlowerPayload then begin
        SwitchPending := False;
        if not ExecAsOriginalUser(PayloadDir + '\flower-settings.exe',
          '--migrate-startup "' + PreviousDir + '\flower-settings.exe"', PayloadDir,
          SW_HIDE, ewWaitUntilTerminated, ExitCode) or (ExitCode <> 0) then begin
          StartupMigrationFailed := True;
          SuppressibleMsgBox('当前用户的开机自启动未能迁移，请检查启动项。', mbInformation, MB_OK, IDOK);
        end;
      end else RegistrationFailed := True;
    end else if Exec(PayloadDir + '\flower-register.exe',
      'register --dll "' + PayloadDir + '\flower.dll"', PayloadDir,
      SW_HIDE, ewWaitUntilTerminated, ExitCode) then begin
      Log('Flower register exit code: ' + IntToStr(ExitCode));
      RegistrationFailed := (ExitCode <> 0) or (not OwnedRegistrationComplete);
      { A first install enables startup for the invoking user without asking. }
      if not RegistrationFailed then EnableStartupForOriginalUser;
    end;
  end;
  if RegistrationFailed then begin
    Log('Flower registration failed; keeping installed files for repair.');
    WizardForm.FinishedLabel.Caption :=
      'Flower 注册失败。文件和卸载入口已保留，不能将本次安装视为成功。请查看安装日志并修复或卸载后重试。';
    SuppressibleMsgBox(WizardForm.FinishedLabel.Caption, mbError, MB_OK, IDOK);
  end else if PreviousDir <> '' then
    WizardForm.FinishedLabel.Caption := 'Flower 已更新，保留原有设置和词典。请重新打开应用，必要时注销后重新登录。'
  else WizardForm.FinishedLabel.Caption :=
      '安装完成。设为默认会为当前用户启用 Flower，并让不同应用共用输入法。升级后请重新打开应用，必要时注销后重新登录。';
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  if (CurPageID = wpFinished) and RegistrationFailed then
    WizardForm.FinishedLabel.Caption :=
      'Flower 注册失败。文件和卸载入口已保留，不能将本次安装视为成功。请查看安装日志并修复或卸载后重试。';
end;

{ The stock "Browse..." button stays on the page; it opens Inno's own folder
  dialog, which carries the "New folder" button. Whatever the user creates or
  picks there only fills the destination box: NextButtonClick still runs the
  unchanged SafeInstallPath / InstallRootAvailable checks on it. }
procedure BrowseDirectoryClick(Sender: TObject);
var
  Directory: String;
begin
  Directory := WizardDirValue;
  if not BrowseForFolder('请选择 Flower 的安装位置：', Directory, True) then Exit;
  Directory := RemoveBackslashUnlessRoot(Directory);
  if Directory = '' then Exit;
  { Inno refreshes its disk-space label and Next button from DirEdit; keep Next
    enabled explicitly so a stale page state cannot block leaving here. }
  WizardForm.DirEdit.Text := Directory;
  WizardForm.NextButton.Enabled := True;
end;

procedure InitializeWizard;
begin
  WizardForm.DirBrowseButton.OnClick := @BrowseDirectoryClick;
end;

function GetCustomSetupExitCode: Integer;
begin
  Result := 0;
  if StartupMigrationFailed then Result := 16;
  if RegistrationFailed then Result := 15;
end;

function InitializeUninstall: Boolean;
var
  Registered, Expected: String;
  ExitCode: Integer;
begin
  Result := False;
  if UninstallSilent then begin
    SuppressibleMsgBox('此测试版仅支持交互卸载。', mbError, MB_OK, IDOK);
    Exit;
  end;
  if SuppressibleMsgBox(
    '请确认各用户已切换到其他输入法，并在“Flower 设置”快捷方式的目标目录以普通权限依次运行 flower-settings.exe --disable-startup 和 flower-register.exe disable，并保存工作。可正常关闭应用以减少占用；未退出的宿主不阻止注销和延后文件清理，占用文件可能需要稍后重启才能删除。卸载不会自动强制结束应用或重启，也不会替任何账户清理自启动或停用；未关闭的自启动项可能成为失效引用。用户词典和设置均保留。是否继续？',
    mbConfirmation, MB_YESNO, IDNO) <> IDYES then Exit;
  { Never execute a helper directly out of a tree whose contents may have
    changed. Copy to Inno's private temporary directory, verify, then inspect. }
  if not FileCopy(PayloadDir + '\flower-register.exe', PathChecker, False) then begin
    MsgBox('无法准备只读目录检查工具，已停止卸载并保留文件。', mbError, MB_OK);
    Exit;
  end;
  PathCheckerReady := True;
  if not SafeInstallPath(ExpandConstant('{app}')) then begin
    MsgBox('安装目录结构或实际访问检查未通过，或文件校验失败，已停止卸载并保留文件。', mbError, MB_OK);
    Exit;
  end;
  if not TrustedPayload then begin
    MsgBox('本包文件校验失败，已停止卸载并保留文件。', mbError, MB_OK);
    Exit;
  end;
  if not HasFlowerRegistration then begin
    Result := True;
    Exit;
  end;
#ifdef ExpectedWowHash
  if RegKeyExists(HKLM32, ClassKey) and not OwnsWowRegistration then begin
    MsgBox('32 位 Flower 注册不属于本次安装，已停止卸载。', mbError, MB_OK);
    Exit;
  end;
#endif
  if not RegQueryStringValue(HKLM64, ClassKey + '\InprocServer32', '', Registered) then begin
    MsgBox('Flower 注册残缺，无法确认路径所有权。已停止卸载并保留文件。', mbError, MB_OK);
    Exit;
  end;
  Expected := CanonicalFile(PayloadDir + '\flower.dll');
  if (Expected = '') or
     (CompareStringOrdinal(Registered, -1, Expected, -1, True) <> 2) then begin
    MsgBox('当前 Flower 注册不属于本次文件，或文件校验失败。已停止卸载，未触及其他安装。', mbError, MB_OK);
    Exit;
  end;
  { Recheck the private copy immediately before executing it for mutation. }
  if CompareText(GetSHA256OfFile(PathChecker), '{#ExpectedToolHash}') <> 0 then begin
    MsgBox('临时注册清理工具校验失败，已停止卸载并保留文件。', mbError, MB_OK);
    Exit;
  end;
  if not Exec(PathChecker, 'unregister', ExpandConstant('{tmp}'),
    SW_HIDE, ewWaitUntilTerminated, ExitCode) then begin
    MsgBox('无法启动 Flower 注册清理工具，已停止卸载并保留文件。', mbError, MB_OK);
    Exit;
  end;
  if (ExitCode <> 0) or HasFlowerRegistration then begin
    MsgBox('Flower 注册清理失败或仍有注册。已停止文件清理，保留 DLL 和工具供修复后重试。', mbError, MB_OK);
    Exit;
  end;
  Log('Flower registration removed; Inno will remove logged files, deferring locked files until restart if needed.');
  Result := True;
end;
