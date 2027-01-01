# The private key that signs the updates (docs/updates.md). Whoever has the app only accepts an
# update signed with it, so a lost key means that nobody can update from inside the app anymore.
#
#   create   makes the key, one time only
#   backup   copies it to a folder that the user picks, and shows its password
#   restore  brings it back from that copy, on this PC or on another one
#   sign     makes the two files of a release from the installer that was built
#
# The key file is encrypted with a random password. The password is encrypted by Windows for this
# user. Neither goes to the repository, to a log or to a command line.
param(
    [Parameter(Mandatory)][ValidateSet('create', 'backup', 'restore', 'sign')][string]$Do,
    [string]$Folder = (Join-Path $env:LOCALAPPDATA '1ce-release\updater'),
    [string]$Installer
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Security, System.Windows.Forms, System.Drawing
[Windows.Forms.Application]::EnableVisualStyles()

$Title = 'Chave de atualização da 1CE Desktop'
$KeyFile = Join-Path $Folder '1ce-updater.key'
$PublicFile = "$KeyFile.pub"
$PasswordFile = Join-Path $Folder 'password.dpapi'
$BackupFile = Join-Path $Folder 'backup.txt'
$Scope = [Security.Cryptography.DataProtectionScope]::CurrentUser
$Files = Join-Path $PSScriptRoot 'files.mjs'

function Get-KeyPassword {
    $bytes = [Security.Cryptography.ProtectedData]::Unprotect([IO.File]::ReadAllBytes($PasswordFile), $null, $Scope)
    [Text.Encoding]::UTF8.GetString($bytes)
}
function Save-KeyPassword([string]$Password) {
    $bytes = [Security.Cryptography.ProtectedData]::Protect([Text.Encoding]::UTF8.GetBytes($Password), $null, $Scope)
    [IO.File]::WriteAllBytes($PasswordFile, $bytes)
}
function New-KeyPassword {
    # 32 letters and digits that are not mistaken for each other, 125 bits
    $letters = 'ABCDEFGHJKLMNPQRSTUVWXYZ23456789'
    $bytes = New-Object byte[] 25
    $random = [Security.Cryptography.RandomNumberGenerator]::Create()
    $random.GetBytes($bytes)
    $random.Dispose()
    $text = -join ($bytes | ForEach-Object { $letters[$_ % 32] })
    ($text -split '(.{5})' | Where-Object { $_ }) -join '-'
}
# Only the child process gets the password, and only while it runs.
function Invoke-Files([string]$Password, [string]$Key, [string[]]$Arguments) {
    $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = $Password
    $env:TAURI_SIGNING_PRIVATE_KEY_PATH = $Key
    try { & node $Files @Arguments } finally {
        Remove-Item Env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD, Env:TAURI_SIGNING_PRIVATE_KEY_PATH -ErrorAction SilentlyContinue
    }
}
function New-Store {
    if (Test-Path $KeyFile) { throw "There is a key in $Folder already. Nothing was changed." }
    New-Item -ItemType Directory -Force $Folder | Out-Null
    $me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    & icacls $Folder /inheritance:r /grant:r "*${me}:(OI)(CI)F" | Out-Null
    if ($LASTEXITCODE) { throw 'Could not protect the folder of the key.' }
}
# The user makes the copy from here, without the repository.
function Save-Shortcut {
    Copy-Item $PSCommandPath (Join-Path $Folder 'key.ps1') -Force
    $line = 'start "" powershell -NoProfile -ExecutionPolicy Bypass -STA -WindowStyle Hidden -File "%~dp0key.ps1" -Do backup -Folder "%~dp0."'
    [IO.File]::WriteAllText((Join-Path $Folder 'Copiar a chave.cmd'), "@echo off`r`n$line`r`n")
}
function Show-Message([string]$Text, [string]$Icon = 'Information') {
    [Windows.Forms.MessageBox]::Show($Text, $Title, 'OK', $Icon) | Out-Null
}
# The password stays out of the clipboard history and of the clipboard that Windows syncs.
function Copy-Password([string]$Password) {
    $data = New-Object Windows.Forms.DataObject
    $data.SetText($Password)
    foreach ($name in 'ExcludeClipboardContentFromMonitorProcessing', 'CanIncludeInClipboardHistory', 'CanUploadToCloudClipboard') {
        $data.SetData($name, (New-Object IO.MemoryStream (, [byte[]](0, 0, 0, 0))))
    }
    [Windows.Forms.Clipboard]::SetDataObject($data, $true)
}
function Show-Password([string]$Password, [string]$Place) {
    $form = New-Object Windows.Forms.Form -Property @{
        Text = $Title; ClientSize = '520,290'; StartPosition = 'CenterScreen'; FormBorderStyle = 'FixedDialog'
        MaximizeBox = $false; MinimizeBox = $false; TopMost = $true; Font = New-Object Drawing.Font('Segoe UI', 10)
    }
    $text = New-Object Windows.Forms.Label -Property @{
        Location = '20,16'; Size = '480,136'
        Text = "O arquivo da chave foi copiado para:`n$Place`n`nFalta a senha dele. Guarde no seu gerenciador de senhas, nunca junto do arquivo."
    }
    $field = New-Object Windows.Forms.TextBox -Property @{
        Location = '20,162'; Size = '480,30'; ReadOnly = $true; Text = $Password; TextAlign = 'Center'
        Font = New-Object Drawing.Font('Consolas', 13); AccessibleName = 'Senha da chave'
    }
    $copy = New-Object Windows.Forms.Button -Property @{ Location = '20,236'; Size = '150,34'; Text = 'Copiar senha' }
    $copy.Add_Click({ Copy-Password $Password; $copy.Text = 'Copiada' })
    $saved = New-Object Windows.Forms.Button -Property @{ Location = '330,236'; Size = '170,34'; Text = 'Já guardei a senha'; DialogResult = 'OK' }
    $form.Controls.AddRange(@($text, $field, $copy, $saved))
    $form.ActiveControl = $copy
    $answer = $form.ShowDialog()
    $form.Dispose()
    $answer -eq 'OK'
}

function New-Key {
    New-Store
    $password = New-KeyPassword
    # first, so that there is never a key without its password
    Save-KeyPassword $password
    Invoke-Files $password '' @('create', $KeyFile) | Out-Null
    if ($LASTEXITCODE -or -not (Test-Path $KeyFile) -or -not (Test-Path $PublicFile)) { throw 'Could not make the key.' }
    Save-Shortcut
    # opens what was saved, so a key that cannot be used is found now
    Invoke-Files (Get-KeyPassword) $KeyFile @('test', $PublicFile) | Out-Null
    if ($LASTEXITCODE) { throw 'The new key does not work.' }
    "Key ready in $Folder. Public key: $PublicFile"
}
function Backup-Key {
    $pick = New-Object Windows.Forms.FolderBrowserDialog -Property @{
        Description = 'Escolha onde guardar a cópia da chave. O melhor é um pendrive.'
    }
    if ($pick.ShowDialog() -ne 'OK') { return }
    $place = Join-Path $pick.SelectedPath '1CE - chave de atualização'
    New-Item -ItemType Directory -Force $place | Out-Null
    foreach ($file in $KeyFile, $PublicFile) {
        $copy = Join-Path $place (Split-Path $file -Leaf)
        if ((Test-Path $copy) -and (Get-FileHash $copy).Hash -ne (Get-FileHash $file).Hash) {
            throw 'Essa pasta já tem outra chave. Escolha outra pasta; nada foi alterado.'
        }
        Copy-Item $file $copy
        if ((Get-FileHash $copy).Hash -ne (Get-FileHash $file).Hash) { throw 'A cópia saiu diferente do original. Tente outra pasta.' }
    }
    $about = "Esta chave assina as atualizações da 1CE Desktop.`r`nEla só abre com a senha, que fica no gerenciador de senhas, nunca aqui.`r`nPara usar em outro PC: scripts/updater/key.ps1 -Do restore, no repositório 1ce-desktop.`r`n"
    [IO.File]::WriteAllText((Join-Path $place 'LEIA-ME.txt'), $about, (New-Object Text.UTF8Encoding $true))
    if (Show-Password (Get-KeyPassword) $place) {
        [IO.File]::WriteAllText($BackupFile, (Get-Date -Format 's'))
        Show-Message 'Pronto. A cópia está feita.'
    }
    else { Show-Message 'O arquivo foi copiado, mas sem a senha ele não serve. Abra de novo quando puder guardar a senha.' 'Warning' }
}
function Restore-Key {
    $pick = New-Object Windows.Forms.OpenFileDialog -Property @{ Title = 'Escolha o arquivo 1ce-updater.key da cópia'; Filter = 'Chave|*.key' }
    if ($pick.ShowDialog() -ne 'OK') { return }
    $secure = Read-Host 'Senha da chave' -AsSecureString
    $password = (New-Object Net.NetworkCredential('', $secure)).Password.Trim().ToUpperInvariant()
    # the copy has to be of the key that the app trusts
    $config = Get-Content (Join-Path $PSScriptRoot '..\..\src-tauri\tauri.conf.json') -Raw | ConvertFrom-Json
    $public = Join-Path ([IO.Path]::GetTempPath()) "1ce-$([guid]::NewGuid()).pub"
    [IO.File]::WriteAllText($public, $config.plugins.updater.pubkey)
    try { Invoke-Files $password $pick.FileName @('test', $public) | Out-Null } finally { Remove-Item $public }
    if ($LASTEXITCODE) { throw 'A senha não abre este arquivo, ou ele não é a chave da 1CE Desktop.' }
    New-Store
    Copy-Item $pick.FileName $KeyFile
    [IO.File]::WriteAllText($PublicFile, $config.plugins.updater.pubkey)
    Save-KeyPassword $password
    Save-Shortcut
    [IO.File]::WriteAllText($BackupFile, (Get-Date -Format 's'))
    "Key ready in $Folder."
}
function Sign-Release {
    # once people have a version, the only key that updates them must not be in a single place
    if (-not (Test-Path $BackupFile)) { throw "Make a copy of the key first: $(Join-Path $Folder 'Copiar a chave.cmd')" }
    Invoke-Files (Get-KeyPassword) $KeyFile (@('sign', $Installer) | Where-Object { $_ })
    if ($LASTEXITCODE) { throw 'The release was not signed.' }
}

try {
    switch ($Do) {
        'create' { New-Key }
        'backup' { Backup-Key }
        'restore' { Restore-Key }
        'sign' { Sign-Release }
    }
}
catch {
    if ($Do -eq 'backup') { Show-Message "Não deu para fazer a cópia. $($_.Exception.Message)" 'Error' }
    else { [Console]::Error.WriteLine($_.Exception.Message) }
    exit 1
}
