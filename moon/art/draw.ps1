# Draws Moon's icon (a crescent on a dark tile) as PNGs; art\pack.js turns them into the .ico.
param([Parameter(Mandatory)][string]$Out)
Add-Type -AssemblyName System.Drawing
New-Item -ItemType Directory -Force $Out | Out-Null
foreach ($size in 16, 24, 32, 48, 64, 128, 256) {
    $big = $size * 4
    $canvas = New-Object Drawing.Bitmap $big, $big
    $g = [Drawing.Graphics]::FromImage($canvas)
    $g.SmoothingMode = 'AntiAlias'
    $g.ScaleTransform($big / 1024, $big / 1024)
    # Small sizes fill more of the square, so the crescent stays readable.
    $inset = if ($size -le 32) { 16 } else { 72 }
    $side = 1024 - 2 * $inset; $r = $side * 0.225 * 2
    $tile = New-Object Drawing.Drawing2D.GraphicsPath
    $tile.AddArc($inset, $inset, $r, $r, 180, 90); $tile.AddArc($inset + $side - $r, $inset, $r, $r, 270, 90)
    $tile.AddArc($inset + $side - $r, $inset + $side - $r, $r, $r, 0, 90); $tile.AddArc($inset, $inset + $side - $r, $r, $r, 90, 90); $tile.CloseFigure()
    $fill = New-Object Drawing.Drawing2D.LinearGradientBrush (New-Object Drawing.Point 0, 0), (New-Object Drawing.Point 0, 1024), ([Drawing.Color]::FromArgb(255, 48, 46, 86)), ([Drawing.Color]::FromArgb(255, 15, 14, 30))
    $g.FillPath($fill, $tile)
    $scale = $side * 0.74 / 780
    $g.TranslateTransform(512 - 372 * $scale, 512 - 402 * $scale); $g.ScaleTransform($scale, $scale)
    $moon = New-Object Drawing.Drawing2D.GraphicsPath
    $moon.AddArc(60, 60, 660, 660, -75, -270); $moon.AddArc(282.1, 65.8, 490, 490, 42.2, 215.6); $moon.CloseFigure()
    $g.FillPath((New-Object Drawing.SolidBrush ([Drawing.Color]::FromArgb(255, 246, 240, 222))), $moon)
    $g.Dispose()
    $small = New-Object Drawing.Bitmap $size, $size
    $h = [Drawing.Graphics]::FromImage($small); $h.InterpolationMode = 'HighQualityBicubic'; $h.PixelOffsetMode = 'HighQuality'
    $h.DrawImage($canvas, 0, 0, $size, $size); $h.Dispose()
    $small.Save((Join-Path $Out "$size.png"), [Drawing.Imaging.ImageFormat]::Png)
}
