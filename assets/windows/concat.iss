; Concat's Windows installer.
;
; Built by build-app.yml with Inno Setup from the staged folder the .msi
; is also made of, so the two ship the same files; this is the one a
; person double-clicks, and it puts Concat in the Start menu and can take
; it out again. Everything it needs is handed in on the command line:
;
;   iscc /DVersion=0.2.15 /DArch=x64compatible /DSuffix=x86_64 ^
;        /DStage=C:\...\stage\Concat-0.2.15-windows-x86_64 /DOut=C:\...\stage ^
;        assets\windows\concat.iss
;
; Arch is Inno's own word for the machine: x64compatible for the x86_64
; build (which also installs on ARM PCs, under emulation), arm64 for the
; native one. Suffix is the bundle's word for it, which names the file.

#ifndef Version
  #error Version is required
#endif
#ifndef Arch
  #error Arch is required: x64compatible or arm64
#endif
#ifndef Suffix
  #error Suffix is required: x86_64 or aarch64
#endif
#ifndef Stage
  #error Stage is required: the staged folder to install
#endif
#ifndef Out
  #define Out "."
#endif

[Setup]
; One id for the life of the product, so an install over an older one is
; an upgrade and not a second copy.
AppId={{7B1E5C3A-3B9E-4F0B-9C6D-2F1D0C0A0C47}
AppName=Concat
AppVersion={#Version}
AppVerName=Concat {#Version}
AppPublisher=Concat contributors
AppPublisherURL=https://github.com/jub0t/Concat
AppSupportURL=https://github.com/jub0t/Concat/issues
AppUpdatesURL=https://github.com/jub0t/Concat/releases
DefaultDirName={autopf}\Concat
DefaultGroupName=Concat
DisableProgramGroupPage=yes
LicenseFile=..\..\LICENSE
OutputDir={#Out}
OutputBaseFilename=Concat-{#Version}-windows-{#Suffix}-setup
SetupIconFile=..\icons\concat.ico
UninstallDisplayIcon={app}\concat.ico
UninstallDisplayName=Concat
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed={#Arch}
ArchitecturesInstallIn64BitMode={#Arch}
; For the user alone unless they ask for the machine: no prompt for an
; administrator to install a video editor into one's own account.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ChangesAssociations=yes
; Follow Windows' display language when the setup speaks it, and ask only
; when it does not.
ShowLanguageDialog=auto

[Languages]
; Every language the app ships. Inno Setup carries the official
; translations. The ones it keeps as unofficial - Chinese, Persian,
; Croatian, Bengali, Hindi, Indonesian, Urdu, Vietnamese - and the ones
; made official lately - Korean, Arabic and Thai, which an older compiler
; lacks - are vendored in languages/ from the Inno Setup 6.7.1 tree
; (https://github.com/jrsoftware/issrc/tree/is-6_7_1/Files/Languages),
; verbatim, so the setup offers them whatever the compiler on the build
; machine ships (#277). Some are in an older format, which the compiler
; still reads with the newer messages in English and a warning for each:
; Traditional Chinese 6.1, Urdu 6.1, Indonesian 6.4, and Bengali and Hindi
; 5.5.3, whose obsolete title and copyright font sizes it ignores.
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "german"; MessagesFile: "compiler:Languages\German.isl"
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "french"; MessagesFile: "compiler:Languages\French.isl"
Name: "italian"; MessagesFile: "compiler:Languages\Italian.isl"
Name: "japanese"; MessagesFile: "compiler:Languages\Japanese.isl"
Name: "brazilianportuguese"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "turkish"; MessagesFile: "compiler:Languages\Turkish.isl"
Name: "chinesesimplified"; MessagesFile: "languages\ChineseSimplified.isl"
Name: "chinesetraditional"; MessagesFile: "languages\ChineseTraditional.isl"
Name: "korean"; MessagesFile: "languages\Korean.isl"
Name: "croatian"; MessagesFile: "languages\Croatian.isl"
Name: "hungarian"; MessagesFile: "compiler:Languages\Hungarian.isl"
Name: "farsi"; MessagesFile: "languages\Farsi.isl"
Name: "dutch"; MessagesFile: "compiler:Languages\Dutch.isl"
Name: "hebrew"; MessagesFile: "compiler:Languages\Hebrew.isl"
Name: "polish"; MessagesFile: "compiler:Languages\Polish.isl"
Name: "ukrainian"; MessagesFile: "compiler:Languages\Ukrainian.isl"
Name: "arabic"; MessagesFile: "languages\Arabic.isl"
Name: "thai"; MessagesFile: "languages\Thai.isl"
Name: "bengali"; MessagesFile: "languages\Bengali.islu"
Name: "hindi"; MessagesFile: "languages\Hindi.islu"
Name: "indonesian"; MessagesFile: "languages\Indonesian.isl"
Name: "urdu"; MessagesFile: "languages\Urdu.isl"
Name: "vietnamese"; MessagesFile: "languages\Vietnamese.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#Stage}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\icons\concat.ico"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Concat"; Filename: "{app}\concat.exe"; IconFilename: "{app}\concat.ico"
; The way in when a graphics driver draws the window as coloured squares:
; it turns off Settings > General > Draw on the GPU, which that window hides.
Name: "{autoprograms}\Concat (safe graphics)"; Filename: "{app}\concat.exe"; Parameters: "--software"; IconFilename: "{app}\concat.ico"
Name: "{autodesktop}\Concat"; Filename: "{app}\concat.exe"; IconFilename: "{app}\concat.ico"; Tasks: desktopicon

[Registry]
; Add an editing verb, not a default player association. The selected
; video is handed to the same quick-edit path as the launch screen's drop.
; Register common extensions as well: an installed player may not expose
; the shared video verb. Keep this list in step with concat.wxs.
#define VideoTypeCount 21
#dim VideoTypes[VideoTypeCount] {"video", ".mp4", ".m4v", ".mkv", ".mov", ".avi", ".webm", ".wmv", ".mpeg", ".mpg", ".m2v", ".ts", ".mts", ".m2ts", ".flv", ".3gp", ".3g2", ".ogv", ".vob", ".asf", ".mxf"}
#define VideoTypeIndex 0
#sub AddVideoVerb
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\{#VideoTypes[VideoTypeIndex]}\shell\Concat.Edit"; ValueType: string; ValueData: "Edit with Concat"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\{#VideoTypes[VideoTypeIndex]}\shell\Concat.Edit"; ValueName: "Icon"; ValueType: string; ValueData: "{app}\concat.ico"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\{#VideoTypes[VideoTypeIndex]}\shell\Concat.Edit"; ValueName: "MultiSelectModel"; ValueType: string; ValueData: "Single"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\{#VideoTypes[VideoTypeIndex]}\shell\Concat.Edit\command"; ValueType: string; ValueData: """{app}\concat.exe"" --edit ""%1"""
#endsub
#for {VideoTypeIndex = 0; VideoTypeIndex < VideoTypeCount; VideoTypeIndex++} AddVideoVerb

[Run]
Filename: "{app}\concat.exe"; Description: "{cm:LaunchProgram,Concat}"; Flags: nowait postinstall skipifsilent

[CustomMessages]
; In English for every language: the vendored translations stay verbatim.
RemoveLocalData=Remove Concat's downloaded models, caches and logs as well?%n%n%1%n%nYour settings are kept.
RemoveLocalDataFailed=Could not remove all of Concat's local data:%n%n%1%n%nSome files may be in use. You can delete this folder manually.

[Code]
// The models, caches and logs live in %LOCALAPPDATA%\app.concat.editor
// (IDENTIFIER in concat-host's dirs.rs), apart from the program, and can
// run to gigabytes (#850). Offer to take them out too, No by default, and
// never in a silent uninstall. The settings in %APPDATA% stay.
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  DataDir: String;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    DataDir := ExpandConstant('{localappdata}\app.concat.editor');
    if (not UninstallSilent) and DirExists(DataDir) then
      if SuppressibleMsgBox(FmtMessage(CustomMessage('RemoveLocalData'), [DataDir]),
          mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES then
        if not DelTree(DataDir, True, True, True) then
        begin
          Log('Failed to remove local data directory: ' + DataDir);
          SuppressibleMsgBox(FmtMessage(CustomMessage('RemoveLocalDataFailed'), [DataDir]),
            mbError, MB_OK, IDOK);
        end;
  end;
end;
