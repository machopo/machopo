; machopo's installer for Windows, compiled by Inno Setup as
; `scripts/dist.py installer` runs it, which defines:
;
;   Files    the folder with what is installed: the .zip's, unpacked
;   Out      the folder, and Name the name without .exe, of what is made
;   Version  the day and the commit, as `machopo --version` says them
;   Numbers  the day, as the four numbers Windows has for a version
;
; The folder, the AppId and the shortcut's name are what a later installer
; finds this one by: with another of them it would be a second machopo beside
; the first, which nothing then updates or removes.

#define App "Machopo Nightly"

[Setup]
AppId={#App}
AppName={#App}
AppVersion={#Version}
AppVerName={#App} {#Version}
AppPublisher=machopo
AppPublisherURL=https://machopo.org
AppUpdatesURL=https://machopo.org/download/
UninstallDisplayName={#App}
UninstallDisplayIcon={app}\machopo.exe
VersionInfoVersion={#Numbers}
; For who runs it alone, so it needs no administrator: an update, which there
; is one of every day, then asks for nothing. `userpf` is
; %LOCALAPPDATA%\Programs.
PrivilegesRequired=lowest
DefaultDirName={userpf}\{#App}
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableReadyPage=yes
; x86-64, which Windows 11 on ARM64 emulates. The sandboxes have been tried on
; no Windows before 11.
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupArchitecture=x64
MinVersion=10.0.22000
OutputDir={#Out}
OutputBaseFilename={#Name}
SetupIconFile=..\icon\machopo.ico
WizardStyle=modern dynamic
Compression=lzma2/max
SolidCompression=yes
ShowLanguageDialog=no
; `InUse` is asked instead. This is Windows' Restart Manager, which gives up
; where a service of Windows' reads the file too, as one does with a program
; that is new to it: Inno Setup then installs over what is open, and fails
; halfway.
CloseApplications=no

[Languages]
; The first is what a system in none of them gets; of the two Chinese, the
; first is what one in neither (Hong Kong's) gets.
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "zhTW"; MessagesFile: "compiler:Languages\ChineseTraditional.isl"
Name: "zhCN"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
Name: "ja"; MessagesFile: "compiler:Languages\Japanese.isl"
Name: "ko"; MessagesFile: "compiler:Languages\Korean.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[InstallDelete]
; What the last one had and this one may not.
Type: filesandordirs; Name: "{app}\licenses"

[Files]
Source: "{#Files}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{userprograms}\{#App}"; Filename: "{app}\machopo.exe"
Name: "{userdesktop}\{#App}"; Filename: "{app}\machopo.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\machopo.exe"; Description: "{cm:LaunchProgram,{#App}}"; Flags: nowait postinstall skipifsilent

[Messages]
; The page with the tasks is the last before it installs: Inno Setup's own
; words say to click "Next" on it.
en.SelectTasksLabel2=Choose what else to do, then click Install.
zhTW.SelectTasksLabel2=選擇要一併進行的工作，然後按「安裝」。
zhCN.SelectTasksLabel2=选择要一并执行的任务，然后点击“安装”。
ja.SelectTasksLabel2=追加で行う作業を選んで、「インストール」をクリックしてください。
ko.SelectTasksLabel2=함께 수행할 작업을 선택한 다음 설치를 클릭하세요.
; What is said once it is removed: the profile is left, as every other machopo
; of its user's has the same one.
en.UninstalledAll=%1 was removed from your computer.%n%nCookies, logins and what sites stored are still in this folder, which any other machopo you have uses too. Delete it yourself if you don't want them:%n%n%%LOCALAPPDATA%%\machopo\User Data
zhTW.UninstalledAll=已從您的電腦移除 %1。%n%nCookie、登入狀態和網站儲存的資料還留在下面的資料夾，您電腦上其他的 machopo 也會用到它。不需要的話，可以自行刪除：%n%n%%LOCALAPPDATA%%\machopo\User Data
zhCN.UninstalledAll=已从您的计算机中移除 %1。%n%nCookie、登录状态和网站存储的数据仍保留在下面的文件夹中，您计算机上其他的 machopo 也会使用它。如果不需要，可以自行删除：%n%n%%LOCALAPPDATA%%\machopo\User Data
ja.UninstalledAll=%1 をコンピューターから削除しました。%n%nCookie、ログイン状態、サイトが保存したデータは次のフォルダーに残っています。このコンピューターにあるほかの machopo もこのフォルダーを使います。不要な場合は、ご自分で削除してください：%n%n%%LOCALAPPDATA%%\machopo\User Data
ko.UninstalledAll=컴퓨터에서 %1을(를) 제거했습니다.%n%n쿠키, 로그인 상태, 사이트가 저장한 데이터는 다음 폴더에 남아 있습니다. 이 컴퓨터의 다른 machopo도 이 폴더를 사용합니다. 필요하지 않으면 직접 삭제하세요:%n%n%%LOCALAPPDATA%%\machopo\User Data

[CustomMessages]
en.InUse=%1 is still open. Close it, then try again.
zhTW.InUse=%1 還開著。請先關閉它，再試一次。
zhCN.InUse=%1 仍在运行。请先关闭它，然后重试。
ja.InUse=%1 がまだ開いています。閉じてから、もう一度お試しください。
ko.InUse=%1이(가) 아직 열려 있습니다. 닫은 다음 다시 시도하세요.

[Code]
{ Whether the machopo in the folder runs, its renderers and GPU process too,
  which are the same program: Windows lets nobody write to one that does. A
  virus scanner that reads it is in the way too, but for a moment: only what
  lasts a second counts. }
function InUse(): Boolean;
var
  Machopo: String;
  Tries: Integer;
begin
  Machopo := ExpandConstant('{app}\machopo.exe');
  Result := FileExists(Machopo);
  Tries := 0;
  while Result and (Tries < 10) do
  begin
    if Tries > 0 then
      Sleep(100);
    Tries := Tries + 1;
    try
      TFileStream.Create(Machopo, fmOpenReadWrite or fmShareDenyNone).Free;
      Result := False;
    except
    end;
  end;
end;

function InUseMessage(): String;
begin
  Result := FmtMessage(CustomMessage('InUse'), ['{#App}']);
end;

{ The last page before it installs stays where it is until machopo is closed.
  Who installs closes it, not we: they know what they wrote in a page. }
function NextButtonClick(CurPageID: Integer): Boolean;
begin
  Result := WizardSilent() or (CurPageID <> wpSelectTasks) or not InUse();
  if not Result then
    MsgBox(InUseMessage(), mbError, MB_OK);
end;

{ Nobody is asked when it runs unseen: it ends, with 7. In both, nothing has
  been changed yet. }
function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if InUse() then
    Result := InUseMessage();
end;

{ As its words say (SelectTasksLabel2). }
procedure CurPageChanged(CurPageID: Integer);
begin
  if CurPageID = wpSelectTasks then
    WizardForm.NextButton.Caption := SetupMessage(msgButtonInstall);
end;

{ Nobody is asked where it is removed unseen, either. }
function InitializeUninstall(): Boolean;
begin
  Result := not InUse();
  while not Result and not UninstallSilent() do
  begin
    if MsgBox(InUseMessage(), mbError, MB_RETRYCANCEL) <> IDRETRY then
      Break;
    Result := not InUse();
  end;
end;
