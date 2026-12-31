# Installs loft on a Windows PC, for this person only and without an administrator:
#   irm https://github.com/nquandt/loft/releases/latest/download/install.ps1 | iex
# Once is enough: loft then updates itself. Messages and keys are elsewhere and stay.
& {
  $ErrorActionPreference = 'Stop'
  # The progress bar makes old versions of PowerShell very slow.
  $ProgressPreference = 'SilentlyContinue'
  [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
  $from = if ($env:LOFT_FROM) { $env:LOFT_FROM } else { 'https://github.com/nquandt/loft/releases/latest/download' }
  if (-not [Environment]::Is64BitOperatingSystem) { throw 'There is no loft for this kind of computer.' }

  $folder = Join-Path $env:LOCALAPPDATA 'Programs\loft'
  $fresh = Join-Path $folder ('.loft-install-' + [Guid]::NewGuid().ToString('N'))
  New-Item -ItemType Directory -Force $fresh | Out-Null
  try {
    Write-Host 'Getting loft...'
    $archive = Join-Path $fresh 'loft.tar.gz'
    Invoke-WebRequest -UseBasicParsing "$from/loft-windows-x64.tar.gz" -OutFile $archive
    & "$env:SystemRoot\System32\tar.exe" -xzf $archive -C $fresh
    if ($LASTEXITCODE -ne 0) { throw 'The download is damaged.' }
    $program = Join-Path $folder 'loft.exe'
    # Windows lets a running program move, but not go.
    if (Test-Path $program) { Move-Item $program (Join-Path $fresh 'old.exe') }
    Move-Item (Join-Path $fresh 'loft.exe') $program
  } finally {
    Remove-Item -Recurse -Force $fresh -ErrorAction SilentlyContinue
  }

  $shell = New-Object -ComObject WScript.Shell
  $shortcut = $shell.CreateShortcut((Join-Path ([Environment]::GetFolderPath('Programs')) 'loft.lnk'))
  $shortcut.TargetPath = $program
  $shortcut.WorkingDirectory = $folder
  $shortcut.Save()
  Write-Host 'loft is in your Start menu. If it was open, close it and open it again.'
  if (-not $env:LOFT_QUIET) { Start-Process $program }
}
