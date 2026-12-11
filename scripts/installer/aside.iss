; Aside Windows installer (Inno Setup 6)
; Build via: iscc /DAppVersion=0.1.0 /DStageDir=..\..\dist\stage-windows scripts\installer\aside.iss

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#ifndef StageDir
  #define StageDir "..\..\dist\stage-windows"
#endif

[Setup]
AppId={{9F4E7A2D-5C8B-4A1E-B7F3-1D6E9A3C8B24}
AppName=Aside
AppVersion={#AppVersion}
AppVerName=Aside {#AppVersion}
AppPublisher=Aside Contributors
AppPublisherURL=https://github.com/KamiyaShiroba/Aside
AppSupportURL=https://github.com/KamiyaShiroba/Aside/issues
AppUpdatesURL=https://github.com/KamiyaShiroba/Aside/releases
DefaultDirName={autopf}\Aside
DefaultGroupName=Aside
AllowNoIcons=yes
LicenseFile=..\..\LICENSE
OutputDir=..\..\dist
OutputBaseFilename=Aside-Setup-{#AppVersion}
SetupIconFile=..\..\assets\icons\aside-icon.ico
UninstallDisplayIcon={app}\Aside.exe
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
AppMutex=Local\AsideDaemon
CloseApplications=yes
CloseApplicationsFilter=Aside.exe,aside-settings.exe,aside-session.exe
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
#if FileExists(CompilerPath + "Languages\ChineseSimplified.isl")
Name: "chinesesimplified"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
#endif

[CustomMessages]
english.VddGroup=Virtual display driver (required to extend the desktop):
english.InstallVddTask=Agree to download and install VirtualDisplayDriver (MttVDD 25.7.23) from GitHub
english.VddDownloadTitle=Downloading virtual display driver
english.VddDownloadSub=Downloading VirtualDisplayDriver 25.7.23 from GitHub…
english.VddDownloadFailedTitle=Virtual display driver download failed
english.VddDownloadFailedBody=Could not download VirtualDisplayDriver 25.7.23. You can retry now, or continue installing Aside and install the driver afterwards.
english.VddRetry=Retry
english.VddContinue=Continue without driver
english.VddPostFailedTitle=Virtual display driver was not installed
english.VddPostFailedBody=Aside is installed, but VirtualDisplayDriver (MttVDD 25.7.23) was not installed. Aside needs this driver to create a virtual display.
english.VddRetryInstall=Retry driver installation
english.VddOpenPage=Open driver download page
english.VddSkipLater=Later

#if FileExists(CompilerPath + "Languages\ChineseSimplified.isl")
chinesesimplified.VddGroup=虚拟屏驱动（创建扩展副屏所需）：
chinesesimplified.InstallVddTask=同意从 GitHub 下载并安装虚拟屏驱动（VirtualDisplayDriver 25.7.23）
chinesesimplified.VddDownloadTitle=正在下载虚拟屏驱动
chinesesimplified.VddDownloadSub=正在从 GitHub 下载 VirtualDisplayDriver 25.7.23…
chinesesimplified.VddDownloadFailedTitle=下载虚拟屏驱动失败
chinesesimplified.VddDownloadFailedBody=无法下载 VirtualDisplayDriver 25.7.23。可以立即重试，或继续完成 Aside 安装后再处理驱动。
chinesesimplified.VddRetry=重试下载
chinesesimplified.VddContinue=继续安装
chinesesimplified.VddPostFailedTitle=虚拟屏驱动尚未安装
chinesesimplified.VddPostFailedBody=Aside 已安装完成，但虚拟屏驱动（VirtualDisplayDriver 25.7.23）未安装成功。没有该驱动时无法创建虚拟扩展屏。
chinesesimplified.VddRetryInstall=重试安装驱动
chinesesimplified.VddOpenPage=打开驱动下载页
chinesesimplified.VddSkipLater=稍后
#endif

[Tasks]
Name: "installvdd"; Description: "{cm:InstallVddTask}"; GroupDescription: "{cm:VddGroup}"; Flags: unchecked; Check: not IsVddInstalled
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#StageDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\Aside"; Filename: "{app}\Aside.exe"
Name: "{group}\{cm:UninstallProgram,Aside}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Aside"; Filename: "{app}\Aside.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\Aside.exe"; Description: "{cm:LaunchProgram,Aside}"; Flags: nowait postinstall skipifsilent

[Code]
const
  VddUrl         = 'https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/download/25.7.23/VirtualDisplayDriver-x86.Driver.Only.zip';
  VddSha256      = 'e24210692b442b39af763536330ce78b423f19342b7a7792c26de3944e418b3a';
  VddReleasePage = 'https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/tag/25.7.23';
  VddZipName     = 'VirtualDisplayDriver-25.7.23.zip';

var
  DownloadPage: TDownloadWizardPage;
  VddDownloaded: Boolean;
  VddInstallFailed: Boolean;

function IsVddInstalled: Boolean;
var
  Names: TArrayOfString;
  I: Integer;
  HwId: String;
begin
  Result := False;
  if RegGetSubkeyNames(HKEY_LOCAL_MACHINE, 'SYSTEM\CurrentControlSet\Enum\ROOT\DISPLAY', Names) then
  begin
    for I := 0 to GetArrayLength(Names) - 1 do
    begin
      if RegQueryMultiStringValue(
           HKEY_LOCAL_MACHINE,
           'SYSTEM\CurrentControlSet\Enum\ROOT\DISPLAY\' + Names[I],
           'HardwareID',
           HwId
         ) and (Pos('MTTVDD', Uppercase(HwId)) > 0) then
      begin
        Result := True;
        Exit;
      end;
    end;
  end;
end;

function DownloadVddArchive: Boolean;
begin
  Result := False;
  DownloadPage.Clear;
  DownloadPage.Add(VddUrl, VddZipName, VddSha256);
  DownloadPage.Show;
  try
    try
      DownloadPage.Download;
      Result := True;
    except
      Result := False;
    end;
  finally
    DownloadPage.Hide;
  end;
end;

function RunVddInstaller: Boolean;
var
  ZipPath, Params: String;
  ErrCode: Integer;
begin
  Result := False;
  ZipPath := ExpandConstant('{tmp}\' + VddZipName);
  if not FileExists(ZipPath) then
    Exit;
  Params := '-NoProfile -ExecutionPolicy Bypass -File "' + ExpandConstant('{app}\install-vdd.ps1') + '" -AutoConsent -ZipPath "' + ZipPath + '"';
  if ShellExec('runas', 'powershell.exe', Params, ExpandConstant('{app}'), SW_HIDE, ewWaitUntilTerminated, ErrCode) then
    Result := (ErrCode = 0);
end;

procedure InitializeWizard;
begin
  DownloadPage := CreateDownloadPage(CustomMessage('VddDownloadTitle'), CustomMessage('VddDownloadSub'), nil);
  VddDownloaded := False;
  VddInstallFailed := False;
end;

function NextButtonClick(CurPageID: Integer): Boolean;
var
  Choice: Integer;
begin
  Result := True;
  if (CurPageID = wpReady) and WizardIsTaskSelected('installvdd') then
  begin
    VddDownloaded := False;
    VddInstallFailed := False;
    while True do
    begin
      if DownloadVddArchive then
      begin
        VddDownloaded := True;
        Break;
      end;
      Choice := TaskDialogMsgBox(
        CustomMessage('VddDownloadFailedTitle'),
        CustomMessage('VddDownloadFailedBody'),
        mbError,
        MB_YESNO,
        [CustomMessage('VddRetry'), CustomMessage('VddContinue')],
        0
      );
      if Choice = IDYES then
        Continue;
      VddInstallFailed := True;
      Break;
    end;
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Choice, ErrCode: Integer;
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('installvdd') then
  begin
    if VddDownloaded then
      VddInstallFailed := not RunVddInstaller;

    while VddInstallFailed do
    begin
      Choice := TaskDialogMsgBox(
        CustomMessage('VddPostFailedTitle'),
        CustomMessage('VddPostFailedBody'),
        mbError,
        MB_YESNOCANCEL,
        [CustomMessage('VddRetryInstall'), CustomMessage('VddOpenPage'), CustomMessage('VddSkipLater')],
        IDYES
      );
      if Choice = IDYES then
      begin
        if not VddDownloaded then
          VddDownloaded := DownloadVddArchive;
        if VddDownloaded then
          VddInstallFailed := not RunVddInstaller;
      end
      else if Choice = IDNO then
      begin
        ShellExec('open', VddReleasePage, '', '', SW_SHOWNORMAL, ewNoWait, ErrCode);
        Break;
      end
      else
        Break;
    end;
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
  begin
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Aside');
  end;
end;
