using System;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Media;

namespace GalaxyBudsClient.Interface.Controls;

/// <summary>
/// Lightweight 30 Hz dual 32-band FFT spectrum visualizer showing Pre-DSP (translucent slate)
/// behind Post-DSP (accent) magnitudes from -96 dBFS to 0 dBFS.
/// </summary>
public sealed class DualSpectrumControl : Control
{
    public static readonly StyledProperty<float[]?> PreSpectrumDbProperty =
        AvaloniaProperty.Register<DualSpectrumControl, float[]?>(nameof(PreSpectrumDb));

    public static readonly StyledProperty<float[]?> PostSpectrumDbProperty =
        AvaloniaProperty.Register<DualSpectrumControl, float[]?>(nameof(PostSpectrumDb));

    private static readonly IBrush BackgroundBrush = new SolidColorBrush(Color.FromArgb(0x28, 0x10, 0x14, 0x1A));
    private static readonly IBrush GridBrush = new SolidColorBrush(Color.FromArgb(0x30, 0x80, 0x8A, 0x99));
    private static readonly IBrush PreBarBrush = new SolidColorBrush(Color.FromArgb(0x78, 0x94, 0xA3, 0xB8));
    private static readonly IBrush PostBarBrush = new SolidColorBrush(Color.FromArgb(0xE8, 0xF9, 0x73, 0x16));
    private static readonly Pen GridPen = new(GridBrush, 1.0);

    static DualSpectrumControl()
    {
        AffectsRender<DualSpectrumControl>(PreSpectrumDbProperty, PostSpectrumDbProperty);
    }

    public float[]? PreSpectrumDb
    {
        get => GetValue(PreSpectrumDbProperty);
        set => SetValue(PreSpectrumDbProperty, value);
    }

    public float[]? PostSpectrumDb
    {
        get => GetValue(PostSpectrumDbProperty);
        set => SetValue(PostSpectrumDbProperty, value);
    }

    public override void Render(DrawingContext context)
    {
        base.Render(context);

        var width = Bounds.Width;
        var height = Bounds.Height;
        if (width <= 4 || height <= 4)
            return;

        var rect = new Rect(0, 0, width, height);
        context.DrawRectangle(BackgroundBrush, null, rect, 6, 6);

        // Horizontal reference lines (-24, -48, -72 dBFS)
        for (var i = 1; i <= 3; i++)
        {
            var y = height * (i / 4.0);
            context.DrawLine(GridPen, new Point(4, y), new Point(width - 4, y));
        }

        const int bins = 32;
        var pre = PreSpectrumDb;
        var post = PostSpectrumDb;
        var padX = 6.0;
        var padY = 6.0;
        var innerW = Math.Max(1.0, width - padX * 2);
        var innerH = Math.Max(1.0, height - padY * 2);
        var slotW = innerW / bins;
        var barW = Math.Max(2.0, slotW - 2.0);

        for (var i = 0; i < bins; i++)
        {
            var x = padX + i * slotW + 1.0;

            var preDb = pre != null && i < pre.Length ? pre[i] : -96.0f;
            var postDb = post != null && i < post.Length ? post[i] : -96.0f;

            var preNorm = Math.Clamp((preDb + 96.0) / 96.0, 0.0, 1.0);
            var postNorm = Math.Clamp((postDb + 96.0) / 96.0, 0.0, 1.0);

            var preH = Math.Max(1.5, preNorm * innerH);
            var postH = Math.Max(1.5, postNorm * innerH);

            context.DrawRectangle(PreBarBrush, null, new Rect(x, padY + (innerH - preH), barW, preH), 2, 2);
            context.DrawRectangle(PostBarBrush, null, new Rect(x, padY + (innerH - postH), barW, postH), 2, 2);
        }
    }
}
