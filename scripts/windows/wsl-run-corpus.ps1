<#
.SYNOPSIS
  Run frcc's end-to-end programs from a Windows host: compile with frcc.exe
  for x86_64 Linux (ELF, System V), link and run them in WSL2.

.DESCRIPTION
  The Windows host target of frcc is COFF; everything of the L/G series
  (long double, GNU attributes, ...) is ELF/System V. This script cross-
  compiles every tests/programs/*.c with `--target x86_64-unknown-linux-gnu`
  (both backends, several -O levels), links the objects inside WSL with GNU
  ld against the distribution's glibc (no gcc, no crt1.o needed; see
  wsl-start.s), runs them and compares stdout and the exit status with the
  `// OUT:` and `// EXIT:` comments, as crates/frc-driver/tests/e2e.rs does.
  There is no gcc comparison. Programs that include headers of the host
  system (glibc, gcc's float.h) cannot be preprocessed on Windows and are
  reported as compile failures.

  Needs: a WSL2 distribution with binutils (as, ld) and glibc, and a built
  frcc.exe (cargo build -p frc-driver). Known: for a non-host target
  Cranelift is given a baseline x86-64 ISA (no SSSE3), so a vectorized
  program such as 29_vector_widen_cond.c or 33_counted_loops.c at -O2/-O3
  does not link with it (`undefined reference to __cranelift_x86_pshufb`;
  -m avx2 does not help); franker-native is not affected.

.EXAMPLE
  scripts\windows\wsl-run-corpus.ps1 -Levels 0,2 -Filter 4
#>
param(
    [string]$Frcc = (Join-Path $PSScriptRoot '..\..\target\debug\frcc.exe'),
    [string]$Programs = (Join-Path $PSScriptRoot '..\..\tests\programs'),
    [string]$Distro = 'Ubuntu',
    [string[]]$Levels = @('0', '2', '3'),
    [string[]]$Backends = @('cranelift', 'franker-native'),
    [string[]]$Extra = @(),
    [string]$Filter = ''
)
$ErrorActionPreference = 'Stop'
$Frcc = (Resolve-Path $Frcc).Path
$Programs = (Resolve-Path $Programs).Path

function ConvertTo-WslPath([string]$p) {
    $full = [System.IO.Path]::GetFullPath($p)
    '/mnt/' + $full.Substring(0, 1).ToLower() + '/' + ($full.Substring(3) -replace '\\', '/')
}

$work = Join-Path $env:TEMP 'frcc-wsl-corpus'
if (Test-Path $work) { Remove-Item $work -Recurse -Force }
New-Item -ItemType Directory $work | Out-Null
$tools = ConvertTo-WslPath $PSScriptRoot

function Invoke-Frcc([string[]]$argv) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Frcc
    $psi.Arguments = ($argv | ForEach-Object { '"' + $_ + '"' }) -join ' '
    $psi.RedirectStandardError = $true; $psi.RedirectStandardOutput = $true; $psi.UseShellExecute = $false
    $p = [System.Diagnostics.Process]::Start($psi)
    $err = $p.StandardError.ReadToEnd(); $null = $p.StandardOutput.ReadToEnd(); $p.WaitForExit()
    @{ Code = $p.ExitCode; Err = $err }
}

$expect = @{}
$compileFail = New-Object System.Collections.Generic.List[string]
foreach ($s in (Get-ChildItem $Programs -Filter '*.c' | Sort-Object Name | Where-Object { $_.Name -like "$Filter*" })) {
    $out = New-Object System.Text.StringBuilder; $exit = 0; $only = $null
    foreach ($line in ([System.IO.File]::ReadAllText($s.FullName) -split "`n")) {
        $line = $line.TrimEnd("`r")
        if ($line.StartsWith('// OUT:')) { $r = $line.Substring(7); if ($r.StartsWith(' ')) { $r = $r.Substring(1) }; [void]$out.Append($r).Append("`n") }
        elseif ($line.StartsWith('// EXIT:')) { $exit = [int]$line.Substring(8).Trim() }
        elseif ($line.StartsWith('// BACKEND:')) { $only = $line.Substring(11).Trim() }
    }
    foreach ($be in $Backends) {
        if ($only -and $be -ne $only) { continue }
        foreach ($l in $Levels) {
            $label = '{0}.{1}.O{2}' -f $s.BaseName, $be, $l
            $argv = @('emit-object', '--verify-ir', '--target', 'x86_64-unknown-linux-gnu', '--backend', $be, "-O$l") + $Extra + @('-o', "$work\$label.o", $s.FullName)
            $r = Invoke-Frcc $argv
            if ($r.Code -ne 0) { $compileFail.Add("$label : " + (($r.Err -replace '\s+', ' ').Trim())); continue }
            $expect[$label] = @{ Out = $out.ToString(); Exit = $exit }
        }
    }
}
"compiled: $($expect.Count)  compile failures: $($compileFail.Count)"
wsl -d $Distro -- bash "$tools/wsl-batch.sh" (ConvertTo-WslPath $work) | Out-Null

$pass = 0; $bad = New-Object System.Collections.Generic.List[string]
foreach ($label in ($expect.Keys | Sort-Object)) {
    $ef = "$work\$label.exit"
    if (-not (Test-Path $ef)) { $bad.Add("$label : not run"); continue }
    $code = (Get-Content $ef -Raw).Trim()
    if ($code -eq 'LINKFAIL') { $bad.Add("$label : link failed: " + ((Get-Content "$work\$label.linkerr" -Raw) -replace '\s+', ' ')); continue }
    if ([System.IO.File]::ReadAllText("$work\$label.out") -ne $expect[$label].Out) { $bad.Add("$label : stdout differs"); continue }
    if ([int]$code -ne $expect[$label].Exit) { $bad.Add("$label : exit $code, expected $($expect[$label].Exit)"); continue }
    $pass++
}
"ran and matched // OUT: and // EXIT:: $pass of $($expect.Count)"
if ($bad.Count) { '--- mismatches:'; $bad | Select-Object -First 40 }
if ($compileFail.Count) { '--- compile failures:'; $compileFail | Select-Object -First 25 | ForEach-Object { if ($_.Length -gt 200) { $_.Substring(0, 200) } else { $_ } } }
if ($bad.Count) { exit 1 }
