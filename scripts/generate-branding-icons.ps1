# Gera icon.ico (16/24/32/48/64/128/256 px), tray-idle.ico, tray-active.ico e icon.png (@1x/@2x)
# seguindo exatamente a grade geometrica v2.0 do Kaze Link (風 estilizado + elo ciano #5BC8E8).
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

$brandDir = Join-Path (Split-Path -Parent $PSScriptRoot) 'resources\branding'
New-Item -ItemType Directory -Force -Path $brandDir | Out-Null

function Render-KazeBitmap {
    param([int]$Size, [ValidateSet('app','tray-idle','tray-active')][string]$Mode = 'app')
    $bmp = New-Object System.Drawing.Bitmap($Size, $Size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)

    $s = [float]$Size / 64.0
    $bg = [System.Drawing.Color]::FromArgb(255, 13, 18, 27)
    $border = [System.Drawing.Color]::FromArgb(255, 37, 51, 73)
    $white = [System.Drawing.Color]::FromArgb(255, 244, 246, 249)
    $cyan = [System.Drawing.Color]::FromArgb(255, 91, 200, 232)
    $green = [System.Drawing.Color]::FromArgb(255, 61, 214, 140)

    # Fundo arredondado Obsidian Ink
    $pad = 4.0 * $s
    $w = 56.0 * $s
    $r = 14.0 * $s
    $gp = New-Object System.Drawing.Drawing2D.GraphicsPath
    $gp.AddArc($pad, $pad, $r * 2, $r * 2, 180, 90)
    $gp.AddArc($pad + $w - $r * 2, $pad, $r * 2, $r * 2, 270, 90)
    $gp.AddArc($pad + $w - $r * 2, $pad + $w - $r * 2, $r * 2, $r * 2, 0, 90)
    $gp.AddArc($pad, $pad + $w - $r * 2, $r * 2, $r * 2, 90, 90)
    $gp.CloseFigure()

    $bgBrush = New-Object System.Drawing.SolidBrush($bg)
    $g.FillPath($bgBrush, $gp)
    $borderPen = New-Object System.Drawing.Pen($(if ($Mode -eq 'tray-active') { $green } else { $border }), [Math]::Max(1.0, 2.5 * $s))
    $g.DrawPath($borderPen, $gp)

    # Espessura adaptada para legibilidade em 16px/24px
    $strokeW = if ($Size -le 24) { [Math]::Max(2.0, 6.2 * $s) } else { 4.8 * $s }
    $penWhite = New-Object System.Drawing.Pen($white, $strokeW)
    $penWhite.StartCap = [System.Drawing.Drawing2D.LineCap]::Round
    $penWhite.EndCap = [System.Drawing.Drawing2D.LineCap]::Round
    $penWhite.LineJoin = [System.Drawing.Drawing2D.LineJoin]::Round

    $penCyan = New-Object System.Drawing.Pen($cyan, $strokeW)
    $penCyan.StartCap = [System.Drawing.Drawing2D.LineCap]::Round
    $penCyan.EndCap = [System.Drawing.Drawing2D.LineCap]::Round

    # Moldura estilizada do 風
    $pts = @(
        (New-Object System.Drawing.PointF((18*$s), (46*$s))),
        (New-Object System.Drawing.PointF((18*$s), (17*$s))),
        (New-Object System.Drawing.PointF((45*$s), (17*$s))),
        (New-Object System.Drawing.PointF((45*$s), (41*$s))),
        (New-Object System.Drawing.PointF((50*$s), (46*$s)))
    )
    $g.DrawLines($penWhite, $pts)

    # Elo central ciano (#5BC8E8)
    $g.DrawArc($penCyan, (24*$s), (24*$s), (16*$s), (16*$s), 180, 120)
    $g.DrawArc($penCyan, (24*$s), (24*$s), (16*$s), (16*$s), 0, 120)

    if ($Size -ge 32) {
        $dotBrush = New-Object System.Drawing.SolidBrush($white)
        $g.FillEllipse($dotBrush, (29*$s), (29*$s), (6*$s), (6*$s))
        $dotBrush.Dispose()
    }

    if ($Mode -eq 'tray-active') {
        $actBrush = New-Object System.Drawing.SolidBrush($green)
        $g.FillEllipse($actBrush, (42*$s), (42*$s), (18*$s), (18*$s))
        $actBrush.Dispose()
    }

    $penWhite.Dispose(); $penCyan.Dispose(); $borderPen.Dispose(); $bgBrush.Dispose(); $gp.Dispose(); $g.Dispose()
    return $bmp
}

function Write-MultiSizeIco {
    param([string]$OutPath, [int[]]$Sizes, [string]$Mode)
    $pngBlobs = @()
    foreach ($sz in $Sizes) {
        $bmp = Render-KazeBitmap -Size $sz -Mode $Mode
        $ms = New-Object System.IO.MemoryStream
        $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
        $pngBlobs += ,($sz, $ms.ToArray())
        $ms.Dispose()
        $bmp.Dispose()
    }
    $fs = [System.IO.File]::Create($OutPath)
    $bw = New-Object System.IO.BinaryWriter($fs)
    # ICONDIR header
    $bw.Write([UInt16]0)
    $bw.Write([UInt16]1)
    $bw.Write([UInt16]$pngBlobs.Count)
    $offset = 6 + (16 * $pngBlobs.Count)
    foreach ($item in $pngBlobs) {
        $sz = $item[0]; $data = $item[1]
        $bw.Write([byte]$(if ($sz -ge 256) { 0 } else { $sz }))
        $bw.Write([byte]$(if ($sz -ge 256) { 0 } else { $sz }))
        $bw.Write([byte]0)
        $bw.Write([byte]0)
        $bw.Write([UInt16]1)
        $bw.Write([UInt16]32)
        $bw.Write([UInt32]$data.Length)
        $bw.Write([UInt32]$offset)
        $offset += $data.Length
    }
    foreach ($item in $pngBlobs) { $bw.Write($item[1]) }
    $bw.Close(); $fs.Close()
}

Write-MultiSizeIco -OutPath (Join-Path $brandDir 'icon.ico') -Sizes @(16,24,32,48,64,128,256) -Mode 'app'
Write-MultiSizeIco -OutPath (Join-Path $brandDir 'tray-idle.ico') -Sizes @(16,20,24,32) -Mode 'tray-idle'
Write-MultiSizeIco -OutPath (Join-Path $brandDir 'tray-active.ico') -Sizes @(16,20,24,32) -Mode 'tray-active'

$png1x = Render-KazeBitmap -Size 256 -Mode 'app'
$png1x.Save((Join-Path $brandDir 'icon.png'), [System.Drawing.Imaging.ImageFormat]::Png)
$png1x.Dispose()

$png2x = Render-KazeBitmap -Size 512 -Mode 'app'
$png2x.Save((Join-Path $brandDir 'icon@2x.png'), [System.Drawing.Imaging.ImageFormat]::Png)
$png2x.Dispose()

Write-Host "Icons v2.0 generated: icon.ico (16..256px), tray-idle.ico, tray-active.ico, icon.png, icon@2x.png"
