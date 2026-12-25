; Inno Setup script for peekrs.
; Built by scripts\package.ps1, which passes AppVersion, SourceDir,
; OutputDir, OutputBaseFilename and RepoRoot via /D defines.
#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef VersionQuad
  #define VersionQuad AppVersion + ".0"
#endif
#ifndef RepoRoot
  #define RepoRoot ".."
#endif
#ifndef SourceDir
  #define SourceDir RepoRoot + "\dist\stage"
#endif
#ifndef OutputDir
  #define OutputDir RepoRoot + "\dist"
#endif
#ifndef OutputBaseFilename
  #define OutputBaseFilename "peekrs-" + AppVersion + "-win64-setup"
#endif

[Setup]
AppId={{B9C1E3A4-7D52-4F1A-9A0E-6D6F3B2C8E71}
AppName=peekrs
AppVersion={#AppVersion}
AppVerName=peekrs {#AppVersion}
AppPublisher=Jonah-77
AppPublisherURL=https://github.com/Jonah-77/peekrs
AppSupportURL=https://github.com/Jonah-77/peekrs/issues
AppUpdatesURL=https://github.com/Jonah-77/peekrs/releases
VersionInfoVersion={#VersionQuad}
VersionInfoProductName=peekrs
VersionInfoProductVersion={#AppVersion}
VersionInfoCompany=Jonah-77
VersionInfoDescription=peekrs 安装程序
VersionInfoCopyright=MIT License
; By default install to the first usable non-system fixed drive, never C:.
DefaultDirName={code:GetDefaultInstallDir}
DefaultGroupName=peekrs
DisableProgramGroupPage=yes
AllowNoIcons=yes
PrivilegesRequired=admin
PrivilegesRequiredOverridesAllowed=commandline
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir={#OutputDir}
OutputBaseFilename={#OutputBaseFilename}
SetupIconFile={#RepoRoot}\assets\peekrs.ico
UninstallDisplayIcon={app}\peekrs.exe
UninstallDisplayName=peekrs {#AppVersion}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ShowLanguageDialog=no
CloseApplications=yes
RestartApplications=no
UsePreviousAppDir=yes

[Languages]
Name: "chinesesimplified"; MessagesFile: "ChineseSimplified.isl"

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "附加任务："; Flags: checkedonce

[Files]
Source: "{#SourceDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Dirs]
; Let the app's built-in updater replace files in its own directory without
; requiring an elevated prompt on every update.
Name: "{app}"; Permissions: users-modify

[Icons]
Name: "{group}\peekrs"; Filename: "{app}\peekrs.exe"; WorkingDir: "{app}"; IconFilename: "{app}\peekrs.exe"; Comment: "按空格快速预览文件"
Name: "{group}\卸载 peekrs"; Filename: "{uninstallexe}"
Name: "{autodesktop}\peekrs"; Filename: "{app}\peekrs.exe"; WorkingDir: "{app}"; IconFilename: "{app}\peekrs.exe"; Comment: "按空格快速预览文件"; Tasks: desktopicon

[Run]
Filename: "{app}\peekrs.exe"; Description: "立即启动 peekrs"; Flags: nowait postinstall skipifsilent runasoriginaluser

[Code]
function GetDefaultInstallDir(Param: string): string;
var
  Index: Integer;
  Drive: string;
  FreeBytes, TotalBytes: Int64;
begin
  // A per-user override (`setup.exe /CURRENTUSER`) cannot write to Program
  // Files, so keep its default inside the user profile.
  if not IsAdminInstallMode() then
  begin
    Result := ExpandConstant('{localappdata}\Programs\peekrs');
    Exit;
  end;
  // Pick the first usable non-system fixed drive (D: onward) with enough
  // free space. This keeps the default install off C: whenever the machine
  // has another usable local disk.
  for Index := Ord('D') to Ord('Z') do
  begin
    Drive := Chr(Index) + ':\';
    if GetSpaceOnDisk64(Drive, FreeBytes, TotalBytes) then
      if (TotalBytes > 0) and (FreeBytes >= 512 * 1024 * 1024) then
      begin
        Result := Chr(Index) + ':\Program Files\peekrs';
        Exit;
      end;
  end;
  // Only C: exists; install there as a last resort.
  Result := 'C:\Program Files\peekrs';
end;