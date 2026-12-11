; RustTSC Windows 安装包定义（Inno Setup 6）。
; 这是什么：一个 EXE 安装包，安装客户端 rusttsc.exe 与服务端 rusttsc-server.exe，
;           注册 Windows 服务、加防火墙规则、建开始菜单项。
; 怎么用：  ISCC.exe /DSrcDir=<暂存目录> /DOutDir=<输出目录> /DVersion=0.1.0 /DArch=x64 rusttsc.iss
;           本地直接跑 packaging/windows/inno/build-inno.ps1 即可，它会拼好这些参数。
; 说明：    SrcDir 里应有 rusttsc.exe、rusttsc-server.exe，可选 rusttsc-gui.exe、LICENSE、README.md。

#ifndef SrcDir
  #define SrcDir "..\..\stage\windows-x64"
#endif
#ifndef OutDir
  #define OutDir "..\..\dist"
#endif
#ifndef Version
  #define Version "0.1.0"
#endif
#ifndef Arch
  #define Arch "x64"
#endif

; 安装包文件名里带上架构，x86 与 x64 可以同时放在同一个 Release 上。
#if Arch == "x64"
  #define ArchSuffix "x64"
  #define ArchAllowed "x64compatible"
#else
  #define ArchSuffix "x86"
  #define ArchAllowed "x86compatible"
#endif

[Setup]
; AppId 固定不变：升级安装与卸载都靠它认同一份产品，改动会导致出现两个条目。
AppId={{B7E1D4C2-3F5A-4C8E-9D21-6A0F7C4B8E13}
AppName=RustTSC
AppVersion={#Version}
AppVerName=RustTSC {#Version}
AppPublisher=DFFurina
AppPublisherURL=https://github.com/DFFurina/RustTSC
AppSupportURL=https://github.com/DFFurina/RustTSC
AppUpdatesURL=https://github.com/DFFurina/RustTSC/releases
DefaultDirName={autopf}\RustTSC
DefaultGroupName=RustTSC
DisableProgramGroupPage=yes
UninstallDisplayName=RustTSC {#Version}
UninstallDisplayIcon={app}\rusttsc.exe
OutputDir={#OutDir}
OutputBaseFilename=RustTSC-{#Version}-{#ArchSuffix}-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
PrivilegesRequired=admin
ArchitecturesAllowed={#ArchAllowed}
#if Arch == "x64"
ArchitecturesInstallIn64BitMode=x64compatible
#endif
MinVersion=10.0
LicenseFile={#SrcDir}\LICENSE
#if FileExists(AddBackslash(SrcDir) + "rusttsc.ico")
SetupIconFile={#SrcDir}\rusttsc.ico
#endif

[Languages]
; 只用官方自带的 Default.isl。ChineseSimplified.isl 不随 Inno Setup 安装包分发，
; 想要中文向导就把官方翻译文件放到 packaging/windows/inno/ 下再在这里加一行。
Name: "en"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
en.CreateDesktopIcon=Create a desktop shortcut
en.StartService=Start the RustTSC service after installation
en.ServerForeground=RustTSC Server (foreground)
en.ServerStatus=RustTSC service status
en.OpenConfigDir=Open the configuration directory

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "startservice"; Description: "{cm:StartService}"; Flags: checkedonce

[Files]
Source: "{#SrcDir}\rusttsc.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SrcDir}\rusttsc-server.exe"; DestDir: "{app}"; Flags: ignoreversion
#if FileExists(AddBackslash(SrcDir) + "rusttsc-gui.exe")
Source: "{#SrcDir}\rusttsc-gui.exe"; DestDir: "{app}"; Flags: ignoreversion
#endif
#if FileExists(AddBackslash(SrcDir) + "rusttsc.ico")
Source: "{#SrcDir}\rusttsc.ico"; DestDir: "{app}"; Flags: ignoreversion
#endif
Source: "{#SrcDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
#if FileExists(AddBackslash(SrcDir) + "README.md")
Source: "{#SrcDir}\README.md"; DestDir: "{app}"; Flags: ignoreversion
#endif

[Icons]
Name: "{group}\RustTSC"; Filename: "{app}\rusttsc.exe"
#if FileExists(AddBackslash(SrcDir) + "rusttsc-gui.exe")
Name: "{group}\RustTSC 图形客户端"; Filename: "{app}\rusttsc-gui.exe"
#endif
Name: "{group}\{cm:ServerForeground}"; Filename: "{app}\rusttsc-server.exe"; Parameters: "--foreground"
Name: "{group}\{cm:ServerStatus}"; Filename: "{cmd}"; Parameters: "/k ""{app}\rusttsc-server.exe status"""; IconFilename: "{app}\rusttsc-server.exe"
Name: "{group}\{cm:OpenConfigDir}"; Filename: "{app}\rusttsc-server.exe"; Parameters: "--init-config"
Name: "{group}\{cm:UninstallProgram,RustTSC}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\RustTSC"; Filename: "{app}\rusttsc.exe"; Tasks: desktopicon

[Run]
; 先落一份默认配置（存在则跳过），否则服务读不到 service.name 会拒绝启动。
Filename: "{app}\rusttsc-server.exe"; Parameters: "--init-config"; Flags: runhidden; \
  Check: NeedInitConfig; StatusMsg: "Writing default server config..."
; 生成（或复用）自签证书；TLS 默认开启，没有证书服务端会在启动时报错。
Filename: "{app}\rusttsc-server.exe"; Parameters: "--gen-cert"; Flags: runhidden; \
  Check: NeedGenCert; StatusMsg: "Generating self-signed certificate..."
; 注册服务：默认手动启动（自动启动由 server.json 的 service.auto_start 决定）。
; 用注册表键判断是否已注册，覆盖安装时不会重复 install。
Filename: "{app}\rusttsc-server.exe"; Parameters: "install"; Flags: runhidden; \
  Check: NeedServiceInstall; StatusMsg: "Registering the RustTSC service..."
; 防火墙放行：只对 rusttsc-server.exe 开 TCP 3389 入站。
; 这里不能沿用 NeedServiceInstall：上一条刚把服务注册好，那个判断此刻已经是假，
; 实测会让规则漏掉。netsh 对已存在的同名规则会返回错误，Inno 不检查退出码，重复安装无害。
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall add rule name=""RustTSC RDP (TCP 3389)"" dir=in action=allow program=""{app}\rusttsc-server.exe"" protocol=TCP localport=3389 enable=yes profile=any"; \
  Flags: runhidden
Filename: "{app}\rusttsc-server.exe"; Parameters: "start"; Flags: runhidden; \
  Tasks: startservice; StatusMsg: "Starting the RustTSC service..."
Filename: "{app}\rusttsc.exe"; Description: "{cm:LaunchProgram,RustTSC}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
; 顺序固定：先停服务，再注销，最后撤防火墙规则。
Filename: "{app}\rusttsc-server.exe"; Parameters: "stop"; Flags: runhidden; RunOnceId: "StopService"
Filename: "{app}\rusttsc-server.exe"; Parameters: "uninstall"; Flags: runhidden; RunOnceId: "RemoveService"
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""RustTSC RDP (TCP 3389)"""; Flags: runhidden; RunOnceId: "RemoveFirewallRule"

[UninstallDelete]
; 只清安装目录里的运行时残留，%ProgramData%\RustTSC（配置与证书）保留，重装后还能用。
Type: filesandordirs; Name: "{app}\logs"

[Code]
// 安装条件：常量要在 [Code] 里展开，直接写在 Check 表达式里 Inno 不接受。
function NeedInitConfig(): Boolean;
begin
  Result := not FileExists(ExpandConstant('{commonappdata}\RustTSC\server.json'));
end;

function NeedGenCert(): Boolean;
begin
  Result := not FileExists(ExpandConstant('{commonappdata}\RustTSC\server.crt'));
end;

function NeedServiceInstall(): Boolean;
begin
  Result := not RegKeyExists(HKLM, 'SYSTEM\CurrentControlSet\Services\RustTSC');
end;
