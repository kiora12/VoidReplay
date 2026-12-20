# Rebuild the multi-resolution Windows icon with the same geometry as design::logo.
using namespace System.Drawing
using namespace System.Drawing.Drawing2D
using namespace System.IO
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

function New-VoidTile([int]$Size) {
    $canvas = [Bitmap]::new($Size, $Size)
    $g = [Graphics]::FromImage($canvas)
    $path = [GraphicsPath]::new()
    $fill = [LinearGradientBrush]::new([Point]::new(0,0), [Point]::new(64,64),
        [Color]::FromArgb(50,45,75), [Color]::FromArgb(13,14,24))
    $rim = [Pen]::new([Color]::FromArgb(96,192,178,255), 1.0)
    $accent = [SolidBrush]::new([Color]::FromArgb(180,160,255))
    $white = [SolidBrush]::new([Color]::FromArgb(246,245,251))
    try {
        $g.SmoothingMode = [SmoothingMode]::AntiAlias
        $g.PixelOffsetMode = [PixelOffsetMode]::Half
        $g.ScaleTransform(($Size/64), ($Size/64))
        $path.AddArc(1,1,29,29,180,90)
        $path.AddArc(34,1,29,29,270,90)
        $path.AddArc(34,34,29,29,0,90)
        $path.AddArc(1,34,29,29,90,90)
        $path.CloseFigure()
        $g.FillPath($fill, $path)
        $g.DrawPath($rim, $path)
        $g.TranslateTransform(9.45,12)
        $g.ScaleTransform(1.1,1.1)
        function Add-VoidPolygon($brush, [int[]]$xy) {
            $points = for ($i=0; $i -lt $xy.Length; $i+=2) { [Point]::new($xy[$i],$xy[$i+1]) }
            $g.FillPolygon($brush,[Point[]]$points)
        }
        Add-VoidPolygon $accent @(0,2, 10,2, 22,31, 18,35)
        Add-VoidPolygon $accent @(18,24, 30,2, 41,2, 22,35, 18,35)
        Add-VoidPolygon $white @(14,2, 26,2, 20,12)
        return $canvas
    } finally {
        foreach ($o in @($g,$path,$fill,$rim,$accent,$white)) { $o.Dispose() }
    }
}

# 32-bit BGRA DIBs with a bottom-up AND mask for classic installer tools.
$sizes = @(16,20,24,32,40,48,64,96,128,256)
$out = [MemoryStream]::new()
$w = [BinaryWriter]::new($out)
try {
    $w.Write([uint16]0)
    $w.Write([uint16]1)
    $w.Write([uint16]$sizes.Count)
    $offset = 6 + 16 * $sizes.Count
    foreach ($n in $sizes) {
        $stride = [int]([Math]::Ceiling($n/32)*4)
        $bytes = 40 + $n * (4*$n + $stride)
        $w.Write([uint16](($n % 256)*257))
        $w.Write([uint16]0)
        $w.Write([uint16]1)
        $w.Write([uint16]32)
        $w.Write([int]$bytes)
        $w.Write([int]$offset)
        $offset += $bytes
    }
    foreach ($n in $sizes) {
        $bitmap = New-VoidTile $n
        try {
            $stride = [int]([Math]::Ceiling($n/32)*4)
            $mask = [byte[]]::new($n*$stride)
            $w.Write([int]40)
            $w.Write([int]$n)
            $w.Write([int](2*$n))
            $w.Write([uint16]1)
            $w.Write([uint16]32)
            $w.Write([byte[]]::new(24))
            for ($y=0; $y -lt $n; $y++) {
                for ($x=0; $x -lt $n; $x++) {
                    $color = $bitmap.GetPixel($x, $n-1-$y)
                    $w.Write($color.ToArgb())
                    if ($color.A -eq 0) {
                        $k = $y*$stride + ($x -shr 3)
                        $mask[$k] = $mask[$k] -bor (128 -shr ($x % 8))
                    }
                }
            }
            $w.Write($mask)
        } finally { $bitmap.Dispose() }
    }
    $w.Flush()
    if ($out.Length -ne $offset) { throw 'Invalid icon length' }
    [File]::WriteAllBytes((Join-Path $PSScriptRoot 'VoidReplay.ico'),$out.ToArray())
} finally { $w.Dispose() }
