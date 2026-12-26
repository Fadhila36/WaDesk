; Inno Setup Script for WaDesk
; Values inside #ifndef can be overridden with ISCC /D, only so tests can build a
; variant that never touches a real installation. Releases use the defaults.
#ifndef MyAppName
  #define MyAppName "WaDesk"
#endif
#define MyAppVersion "1.0.28"
#define MyAppPublisher "WaDesk Team"
#define MyAppURL "https://github.com/Fadhila36/WaDesk"
#define MyAppExeName "wadesk.exe"
; In Inno Setup, {{ escapes a literal opening curly brace for GUID
#ifndef MyAppId
  #define MyAppId "{{D37D0602-B81E-4E6A-B68C-C877DDF75390}"
#endif
#ifndef MyAppExeSource
  #define MyAppExeSource "..\..\target\release\wadesk.exe"
#endif
; Must match AppPaths in src/config.rs
#ifndef DataParentDir
  #define DataParentDir "{userappdata}"
#endif
#ifndef DataDirName
  #define DataDirName "WaDesk"
#endif
; Must match VALUE_NAME in src/gui/autostart.rs
#ifndef RunValueName
  #define RunValueName "WaDesk"
#endif
; Must match the window class in src/gui/window.rs
#ifndef WindowClassName
  #define WindowClassName "WaDeskWindowClass"
#endif

[Setup]
AppId={#MyAppId}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}
AppUpdatesURL={#MyAppURL}
DefaultDirName={autopf}\{#MyAppName}
DisableProgramGroupPage=yes
DefaultGroupName={#MyAppName}
OutputDir=..\..\win-artifacts
OutputBaseFilename=WaDesk-Setup-{#MyAppVersion}-x86_64
SetupIconFile=..\..\assets\icon.ico
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesInstallIn64BitMode=x64
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "{#MyAppExeSource}"; DestDir: "{app}"; DestName: "{#MyAppExeName}"; Flags: ignoreversion
Source: "..\..\assets\icon.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\icon.ico"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\icon.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent

[Code]
const
  NL = #13#10;
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  ReparsePointAttribute = $400;
  SharingViolation = 32;
  // WebView2 child processes can hold files for a while after WaDesk exits.
  DeleteAttempts = 30;
  DeleteRetryDelay = 500;
  // A delete answer counts only after its question has been responsive for this
  // many timer ticks (1.5 s; the longest double-click time in Windows is 0.9 s).
  AnswerTickInterval = 100;
  AnswerTicksRequired = 15;

type
  TDataState = (dsMissing, dsReady, dsUnsafe, dsUnknownOwner);
  TTokenUserBuffer = array[0..31] of DWORD;

var
  DataDir: String;
  DataState: TDataState;
  DeleteDataRequested: Boolean;
  AnswerTicks: Integer;

function GetShellWindow: HWND;
  external 'GetShellWindow@user32.dll stdcall uninstallonly';
function GetWindowThreadProcessId(Wnd: HWND; var ProcessId: DWORD): DWORD;
  external 'GetWindowThreadProcessId@user32.dll stdcall uninstallonly';
function GetCurrentProcess: THandle;
  external 'GetCurrentProcess@kernel32.dll stdcall uninstallonly';
function OpenProcess(Access, Inherit, ProcessId: DWORD): THandle;
  external 'OpenProcess@kernel32.dll stdcall uninstallonly';
function CloseHandle(Handle: THandle): BOOL;
  external 'CloseHandle@kernel32.dll stdcall uninstallonly';
function CreateFile(Name: String; Access, Share: DWORD; Security: THandle;
  Disposition, Flags: DWORD; Template: THandle): THandle;
  external 'CreateFileW@kernel32.dll stdcall uninstallonly';
function OpenProcessToken(Process: THandle; Access: DWORD; var Token: THandle): BOOL;
  external 'OpenProcessToken@advapi32.dll stdcall uninstallonly';
function GetTokenInformation(Token: THandle; InfoClass: DWORD;
  var Info: TTokenUserBuffer; Size: DWORD; var Needed: DWORD): BOOL;
  external 'GetTokenInformation@advapi32.dll stdcall uninstallonly';
function SetTimer(Wnd: HWND; Id: UINT_PTR; Interval: UINT; Callback: INT_PTR): UINT_PTR;
  external 'SetTimer@user32.dll stdcall uninstallonly';
function KillTimer(Wnd: HWND; Id: UINT_PTR): BOOL;
  external 'KillTimer@user32.dll stdcall uninstallonly';

// Returns the SID of a process owner as text, or '' when it cannot be read.
function ProcessUser(Process: THandle): String;
var
  Token: THandle;
  Info: TTokenUserBuffer;
  Needed, Count: DWORD;
  First, Last, I: Integer;
begin
  Result := '';
  // 8 = TOKEN_QUERY
  if not OpenProcessToken(Process, 8, Token) then
    Exit;
  try
    // 1 = TokenUser. The SID follows a header of 8 bytes (32-bit) or 16 (64-bit).
    if not GetTokenInformation(Token, 1, Info, 128, Needed) then
      Exit;
    First := 2;
    while First <= 4 do begin
      Count := (Info[First] shr 8) and 255;
      if ((Info[First] and 255) = 1) and (Count >= 1) and (Count <= 15) and
         (DWORD(First) * 4 + 8 + Count * 4 = Needed) then begin
        Last := First + 1 + Integer(Count);
        for I := First to Last do
          Result := Result + IntToStr(Info[I]) + '.';
        Exit;
      end;
      First := First + 2;
    end;
  finally
    CloseHandle(Token);
  end;
end;

// An elevated uninstaller can run as another account, and then {userappdata}
// belongs to that account. Only trust it when the desktop has the same user.
function RunsAsDesktopUser: Boolean;
var
  ProcessId: DWORD;
  Process: THandle;
  DesktopUser: String;
begin
  Result := False;
  ProcessId := 0;
  if GetShellWindow = 0 then
    Exit;
  GetWindowThreadProcessId(GetShellWindow, ProcessId);
  if ProcessId = 0 then
    Exit;
  // $1000 = PROCESS_QUERY_LIMITED_INFORMATION
  Process := OpenProcess($1000, 0, ProcessId);
  if Process = 0 then
    Exit;
  try
    DesktopUser := ProcessUser(Process);
  finally
    CloseHandle(Process);
  end;
  Result := (DesktopUser <> '') and (DesktopUser = ProcessUser(GetCurrentProcess));
end;

function IsPlainDirectory(const Path: String): Boolean;
var
  FindRec: TFindRec;
begin
  Result := False;
  if FindFirst(Path, FindRec) then
    try
      Result := ((FindRec.Attributes and FILE_ATTRIBUTE_DIRECTORY) <> 0) and
        ((FindRec.Attributes and ReparsePointAttribute) = 0);
    finally
      FindClose(FindRec);
    end;
end;

procedure ResolveDataDir;
var
  Parent, Path: String;
begin
  DataDir := '';
  DataState := dsUnsafe;
  try
    if not RunsAsDesktopUser then begin
      DataState := dsUnknownOwner;
      Exit;
    end;
    // WaDesk itself reads %APPDATA%, so both must name the same folder.
    if CompareText(RemoveBackslashUnlessRoot(GetEnv('APPDATA')),
       RemoveBackslashUnlessRoot(ExpandConstant('{userappdata}'))) <> 0 then
      Exit;
    Parent := RemoveBackslashUnlessRoot(ExpandConstant('{#DataParentDir}'));
    if (Length(Parent) < 4) or (ExtractFileDrive(Parent) = '') or not DirExists(Parent) then
      Exit;
    Path := AddBackslash(Parent) + '{#DataDirName}';
    // Also rejects an empty folder name or one that contains a separator.
    if (Length(ExtractFileName(Path)) < 3) or
       (CompareText(ExtractFileName(Path), '{#DataDirName}') <> 0) or
       (CompareText(ExtractFileDir(Path), Parent) <> 0) then
      Exit;
    DataDir := Path;
    if not DirExists(Path) then
      DataState := dsMissing
    else if IsPlainDirectory(Path) then
      DataState := dsReady;
  except
    Log('Cannot resolve the data folder: ' + GetExceptionMessage);
    DataState := dsUnsafe;
  end;
end;

function IsWindowOpen: Boolean;
begin
  Result := FindWindowByClassName('{#WindowClassName}') <> 0;
end;

// The window covers a portable copy; the locked exe covers a process that is
// still exiting or that runs in another Windows session.
function IsAppRunning: Boolean;
var
  Exe: String;
  Handle: THandle;
begin
  Result := IsWindowOpen;
  Exe := ExpandConstant('{app}\{#MyAppExeName}');
  if Result or not FileExists(Exe) then
    Exit;
  // GENERIC_WRITE, share everything, OPEN_EXISTING. This does not alter the file.
  Handle := CreateFile(Exe, $40000000, 7, 0, 3, 0, 0);
  Result := DLLGetLastError = SharingViolation;
  if not Result then
    CloseHandle(Handle);
end;

procedure WaitForAppExit;
var
  Text: String;
begin
  while IsAppRunning do begin
    if UninstallSilent then begin
      Log('{#MyAppName} is running; silent uninstall cancelled.');
      Abort;
    end;
    Text := 'Menutup jendela hanya menyembunyikan {#MyAppName} ke tray. ' +
      'Klik kanan ikon {#MyAppName} di tray, pilih Keluar, lalu pilih Coba lagi. ' +
      'Jika memakai beberapa akun, keluar dari semuanya.';
    if IsAdminInstallMode then
      Text := Text + NL + NL + '{#MyAppName} juga mungkin sedang dibuka oleh pengguna Windows lain.';
    if SuppressibleTaskDialogMsgBox('{#MyAppName} masih berjalan', Text, mbError,
       MB_RETRYCANCEL, ['Coba lagi', 'Batalkan uninstall'], 0, IDCANCEL) <> IDRETRY then
      Abort;
  end;
end;

procedure CountAnswerTick(Wnd: HWND; Msg: UINT; Id: UINT_PTR; Time: DWORD);
begin
  AnswerTicks := AnswerTicks + 1;
end;

// Returns True only for a considered delete answer, and aborts on cancel. The
// question can open under the pointer, so the second half of a double-click could
// choose delete. Such an early answer is ignored and the question asked again.
// Ticks are counted instead of time because Windows delivers them only after
// pending input: a click made while the dialog was still loading stays early.
// Without a timer no answer counts, so a failure here can never delete data.
function AskToDelete(const Title, Text, KeepLabel, DeleteLabel: String): Boolean;
var
  Timer: UINT_PTR;
  Answer: Integer;
  Note: String;
begin
  Result := False;
  Note := '';
  repeat
    AnswerTicks := 0;
    Timer := SetTimer(0, 0, AnswerTickInterval, CreateCallback(@CountAnswerTick));
    try
      // Task dialogs ignore MB_DEFBUTTON2: Enter picks the first button, while Esc
      // and closing the dialog return IDCANCEL.
      Answer := SuppressibleTaskDialogMsgBox(Title, Note + Text, mbConfirmation,
        MB_YESNOCANCEL, [KeepLabel, DeleteLabel, 'Batalkan uninstall'], 0, IDYES);
    finally
      KillTimer(0, Timer);
    end;
    if Answer = IDCANCEL then
      Abort;
    if Answer <> IDNO then
      Exit;
    Result := AnswerTicks >= AnswerTicksRequired;
    if not Result then
      Log('Ignored a delete answer given too soon after the question opened.');
    Note := 'Pilihan hapus tadi diabaikan karena diklik terlalu cepat. Silakan pilih lagi.' + NL + NL;
  until Result;
end;

procedure AskAboutData;
var
  Text: String;
begin
  Text := 'Menghapus data akan menghilangkan sesi login semua akun, pengaturan, dan token ' +
    '{#MyAppName} di komputer ini. Versi portable {#MyAppName} memakai folder data yang sama, ' +
    'jadi datanya ikut terhapus. Tindakan ini tidak dapat dibatalkan.' + NL + NL +
    'Perangkat ini tetap terdaftar di WhatsApp pada ponsel sampai Anda menghapusnya ' +
    'di menu Perangkat tertaut.' + NL + NL + 'Folder data: ' + DataDir;
  if IsAdminInstallMode then
    Text := Text + NL + NL + 'Hanya data akun Windows Anda yang dihapus. ' +
      'Data pengguna Windows lain tetap ada.';
  if not AskToDelete('Hapus juga data {#MyAppName}?', Text,
    'Simpan data' + NL + 'Akun dan pengaturan dapat dipakai lagi jika {#MyAppName} dipasang kembali.',
    'Hapus data' + NL + 'Hapus permanen semua data {#MyAppName} setelah aplikasi dihapus.') then
    Exit;
  DeleteDataRequested := AskToDelete('Yakin ingin menghapus semua data {#MyAppName}?',
    'Anda harus menautkan ulang semua akun jika ingin memakai {#MyAppName} lagi di komputer ini. ' +
    'Data yang sudah dihapus tidak dapat dikembalikan.' + NL + NL + 'Folder data: ' + DataDir,
    'Tidak, simpan data' + NL + 'Aplikasi tetap dihapus, tetapi akun dan pengaturan disimpan.',
    'Ya, hapus permanen' + NL + 'Hapus aplikasi beserta semua data {#MyAppName}.');
end;
procedure RemoveAutostart;
var
  Command, Exe, Next: String;
begin
  if not RegQueryStringValue(HKCU, RunKey, '{#RunValueName}', Command) then
    Exit;
  Exe := ExpandConstant('{app}\{#MyAppExeName}');
  if Copy(Command, 1, 1) = '"' then
    Exe := '"' + Exe + '"';
  Next := Copy(Command, Length(Exe) + 1, 1);
  if (CompareText(Copy(Command, 1, Length(Exe)), Exe) = 0) and ((Next = '') or (Next = ' ')) then
    if not RegDeleteValue(HKCU, RunKey, '{#RunValueName}') then
      Log('Cannot remove the autostart value.');
end;

// The \\?\ form also reaches paths over 260 characters.
function ExtendedPath(const Path: String): String;
begin
  Result := ExpandFileName(Path);
  if Copy(Result, 2, 2) = ':\' then
    Result := '\\?\' + Result
  else if (Copy(Result, 1, 2) = '\\') and (Copy(Result, 3, 1) <> '?') and
     (Copy(Result, 3, 1) <> '.') then
    Result := '\\?\UNC\' + Copy(Result, 3, Length(Result));
end;

function TryDeleteData: Boolean;
var
  Attempt: Integer;
begin
  for Attempt := 1 to DeleteAttempts do begin
    Result := not DirExists(DataDir);
    // DelTree removes links inside the folder without following them. For a
    // link in place of the folder it would report success and leave the data.
    if Result or IsWindowOpen or not IsPlainDirectory(DataDir) then
      Exit;
    Result := DelTree(ExtendedPath(DataDir), True, True, True) and not DirExists(DataDir);
    if Result then
      Exit;
    Sleep(DeleteRetryDelay);
  end;
end;

procedure DeleteData;
begin
  if FileExists(ExpandConstant('{app}\{#MyAppExeName}')) then begin
    MsgBox('{#MyAppName} belum terhapus, jadi datanya tidak dihapus.' + NL + NL +
      'Folder data: ' + DataDir, mbError, MB_OK);
    Exit;
  end;
  while not TryDeleteData do
    if SuppressibleTaskDialogMsgBox('Data {#MyAppName} belum terhapus sepenuhnya',
       'Sebagian atau semua data masih ada, mungkin karena sedang dipakai program lain. ' +
       'Tutup {#MyAppName} jika masih terbuka, lalu coba lagi, atau hapus folder ini sendiri:' +
       NL + NL + DataDir, mbError, MB_RETRYCANCEL, ['Coba lagi', 'Biarkan data'],
       0, IDCANCEL) <> IDRETRY then
      Exit;
end;

procedure ExplainKeptData;
var
  Path: String;
begin
  if DataState = dsUnknownOwner then
    MsgBox('Data {#MyAppName} tidak dihapus karena uninstaller tidak dapat memastikan ' +
      'akun Windows pemiliknya.' + NL + NL + 'Untuk menghapusnya, masuk ke akun Windows ' +
      'yang memakai {#MyAppName}, lalu hapus folder:' + NL + '%APPDATA%\{#DataDirName}',
      mbInformation, MB_OK)
  else if DataState = dsUnsafe then begin
    Path := DataDir;
    if Path = '' then
      Path := '%APPDATA%\{#DataDirName}';
    MsgBox('Data {#MyAppName} tidak dihapus karena foldernya berupa tautan atau ' +
      'lokasinya tidak dapat dipastikan.' + NL + NL + 'Lokasi data:' + NL + Path,
      mbInformation, MB_OK);
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  // usAppMutexCheck runs after the user confirms and before anything is removed.
  if CurUninstallStep = usAppMutexCheck then begin
    WaitForAppExit;
    if not UninstallSilent then begin
      ResolveDataDir;
      if DataState = dsReady then
        AskAboutData;
    end;
  end else if CurUninstallStep = usPostUninstall then begin
    RemoveAutostart;
    if DeleteDataRequested then
      DeleteData
    else if not UninstallSilent then
      ExplainKeptData;
  end;
end;

#ifdef PreprocessedOutput
  #expr SaveToFile(PreprocessedOutput)
#endif
