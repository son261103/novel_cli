#ifndef AppVersion
  #error AppVersion must be supplied by the release build
#endif

[Setup]
AppId=son261103.novel_cli
AppName=Novel
AppVersion={#AppVersion}
AppPublisher=son261103
AppPublisherURL=https://github.com/son261103/novel_cli
AppSupportURL=https://github.com/son261103/novel_cli/issues
AppUpdatesURL=https://github.com/son261103/novel_cli/releases/latest
DefaultDirName={localappdata}\Programs\novel
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir=..\..\dist
OutputBaseFilename=novel-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ChangesEnvironment=yes
CloseApplications=yes
RestartApplications=no
UninstallDisplayIcon={app}\novel.exe
SetupLogging=yes

[Files]
Source: "..\..\dist\novel.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Novel"; Filename: "{app}\novel.exe"; WorkingDir: "{app}"

[Messages]
FinishedLabel=Novel is installed. Open a new terminal window and type novel to start reading. To update later, run novel update or install a newer setup file.

[Code]
const
  InstallerKey = 'Software\novel_cli\Installer';

function NormalizePathEntry(Value: String): String;
begin
  Value := Trim(Value);
  if (Length(Value) >= 2) and (Value[1] = '"') and
     (Value[Length(Value)] = '"') then
    Value := Copy(Value, 2, Length(Value) - 2);
  Result := Lowercase(RemoveBackslashUnlessRoot(Value));
end;

function ContainsPathEntry(Value, Directory: String): Boolean;
var
  Part: String;
  Separator: Integer;
begin
  Result := False;
  while Value <> '' do begin
    Separator := Pos(';', Value);
    if Separator = 0 then Separator := Length(Value) + 1;
    Part := Copy(Value, 1, Separator - 1);
    Delete(Value, 1, Separator);
    if NormalizePathEntry(Part) = NormalizePathEntry(Directory) then begin
      Result := True;
      Exit;
    end;
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  UserPath, Directory: String;
begin
  if CurStep <> ssPostInstall then Exit;
  Directory := ExpandConstant('{app}');
  UserPath := '';
  if RegValueExists(HKCU, 'Environment', 'Path') and
     not RegQueryStringValue(HKCU, 'Environment', 'Path', UserPath) then
    RaiseException('Unable to read your user PATH.');
  if not ContainsPathEntry(UserPath, Directory) then begin
    if (UserPath <> '') and (UserPath[Length(UserPath)] <> ';') then
      UserPath := UserPath + ';';
    if not RegWriteExpandStringValue(HKCU, 'Environment', 'Path', UserPath + Directory) then
      RaiseException('Unable to add Novel to your user PATH.');
    { Preserve this marker on upgrades; remove only the entry we added. }
    RegWriteStringValue(HKCU, InstallerKey, 'AddedPath', Directory);
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  UserPath, Directory, Part, RemainingPath: String;
  Separator: Integer;
  HasPart, LastPart: Boolean;
begin
  if CurUninstallStep <> usPostUninstall then Exit;
  if not RegQueryStringValue(HKCU, InstallerKey, 'AddedPath', Directory) then Exit;
  if RegQueryStringValue(HKCU, 'Environment', 'Path', UserPath) then begin
    RemainingPath := '';
    HasPart := False;
    repeat
      Separator := Pos(';', UserPath);
      LastPart := Separator = 0;
      if LastPart then Separator := Length(UserPath) + 1;
      Part := Copy(UserPath, 1, Separator - 1);
      Delete(UserPath, 1, Separator);
      if NormalizePathEntry(Part) <> NormalizePathEntry(Directory) then begin
        if HasPart then RemainingPath := RemainingPath + ';';
        RemainingPath := RemainingPath + Part;
        HasPart := True;
      end;
    until LastPart;
    if not RegWriteExpandStringValue(HKCU, 'Environment', 'Path', RemainingPath) then
      Log('Unable to remove Novel from the user PATH.');
  end;
  RegDeleteKeyIncludingSubkeys(HKCU, InstallerKey);
end;
