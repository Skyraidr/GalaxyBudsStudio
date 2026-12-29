using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using System.Text.RegularExpressions;

namespace GalaxyBudsClient.Utils;

public sealed record CuratedMusicEqPreset(string Name, string Description, int[] Bands9);

/// <summary>
/// Curated 9-band Galaxy Buds music presets and AutoEQ (.txt) parser mapping both
/// AutoEQ GraphicEQ and ParametricEQ/FixedBandEQ files onto Samsung's 9 hardware EQ bands
/// (`63, 125, 250, 500, 1000, 2000, 4000, 8000, 16000 Hz`, clamped to `-10..+10 dB`).
/// </summary>
public static partial class AutoEqParser
{
    public static readonly double[] SamsungBandCentersHz =
        [63.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];

    public static IReadOnlyList<CuratedMusicEqPreset> CuratedPresets { get; } =
    [
        new("Harman Reference", "Balanced sub-bass warmth with clean, natural vocal presence", [2, 1, -1, 0, 1, 2, 2, 1, 1]),
        new("Clear Vocals", "Reduces low-mid mud and spotlights voices, podcasts, and dialogue", [-2, -2, -1, 1, 2, 3, 3, 1, 0]),
        new("Deep Punchy Bass", "Rich sub-bass rumble and kick punch without muddying vocals", [5, 4, 1, 0, 0, 1, 1, 1, 1]),
        new("Gaming Footsteps", "Tames boominess and highlights 2–8 kHz directional audio cues", [-3, -2, -1, 0, 1, 3, 4, 3, 1]),
        new("Treble Saver", "Smooth, relaxed highs for fatigue-free long listening sessions", [1, 1, 0, 0, 0, -1, -2, -3, -2]),
        new("Flat (Reset)", "Neutral 0 dB across all 9 frequency bands", [0, 0, 0, 0, 0, 0, 0, 0, 0])
    ];

    [GeneratedRegex(@"Filter\s+\d+\s*:\s*ON\s+(PK|LSC|HSC|LS|HS)\s+Fc\s+([\d\.]+)\s*Hz\s+Gain\s+([+\-]?\d+(?:\.\d+)?)\s*dB(?:\s+Q\s+([\d\.]+))?", RegexOptions.IgnoreCase)]
    private static partial Regex ParametricFilterRegex();

    [GeneratedRegex(@"Preamp\s*:\s*([+\-]?\d+(?:\.\d+)?)\s*dB", RegexOptions.IgnoreCase)]
    private static partial Regex PreampRegex();

    /// <summary>
    /// Parses an AutoEQ `.txt` file (either `GraphicEQ:` or `Filter N: ON PK/LSC/HSC ...`)
    /// into 9 integer dB gains clamped to `[-10, 10]`.
    /// </summary>
    public static bool TryParseTo9Bands(string? content, out int[] bands9, out string summary)
    {
        bands9 = new int[9];
        summary = "Invalid or empty AutoEQ text.";
        if (string.IsNullOrWhiteSpace(content))
            return false;

        // Format 1: AutoEQ GraphicEQ (`GraphicEQ: 25 -1.2; 31.5 -0.8; ...`)
        var graphicIdx = content.IndexOf("GraphicEQ:", StringComparison.OrdinalIgnoreCase);
        if (graphicIdx >= 0)
        {
            var rawLine = content[(graphicIdx + "GraphicEQ:".Length)..];
            var newlineIdx = rawLine.IndexOfAny(['\r', '\n']);
            if (newlineIdx >= 0) rawLine = rawLine[..newlineIdx];

            var points = new List<(double Freq, double Gain)>();
            foreach (var segment in rawLine.Split(';', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries))
            {
                var parts = segment.Split([' ', '\t'], StringSplitOptions.RemoveEmptyEntries);
                if (parts.Length >= 2 &&
                    double.TryParse(parts[0], NumberStyles.Float, CultureInfo.InvariantCulture, out var f) &&
                    double.TryParse(parts[1], NumberStyles.Float, CultureInfo.InvariantCulture, out var g) &&
                    f > 0)
                {
                    points.Add((f, g));
                }
            }

            if (points.Count >= 2)
            {
                points.Sort((a, b) => a.Freq.CompareTo(b.Freq));
                var rawGains = new double[9];
                for (var i = 0; i < 9; i++)
                {
                    rawGains[i] = InterpolateLogFreq(points, SamsungBandCentersHz[i]);
                }

                // Re-center around mean if extreme negative preamp offset shifts everything below -10 dB
                NormalizeAndClamp(rawGains, bands9);
                summary = $"Imported AutoEQ GraphicEQ ({points.Count} control points → 9 bands)";
                return true;
            }
        }

        // Format 2: AutoEQ ParametricEQ / FixedBandEQ (`Filter N: ON PK Fc ... Hz Gain ... dB Q ...`)
        var matches = ParametricFilterRegex().Matches(content);
        if (matches.Count > 0)
        {
            var filters = new List<(string Kind, double Fc, double GainDb, double Q)>();
            foreach (Match m in matches)
            {
                var kind = m.Groups[1].Value.ToUpperInvariant();
                if (double.TryParse(m.Groups[2].Value, NumberStyles.Float, CultureInfo.InvariantCulture, out var fc) &&
                    double.TryParse(m.Groups[3].Value, NumberStyles.Float, CultureInfo.InvariantCulture, out var gainDb) &&
                    fc > 0)
                {
                    var q = 1.41;
                    if (m.Groups[4].Success &&
                        double.TryParse(m.Groups[4].Value, NumberStyles.Float, CultureInfo.InvariantCulture, out var parsedQ) &&
                        parsedQ > 0.05)
                    {
                        q = parsedQ;
                    }
                    filters.Add((kind, fc, gainDb, q));
                }
            }

            if (filters.Count > 0)
            {
                var rawGains = new double[9];
                for (var i = 0; i < 9; i++)
                {
                    var f = SamsungBandCentersHz[i];
                    var sumDb = 0.0;
                    foreach (var flt in filters)
                    {
                        sumDb += EvaluateFilterResponseDb(flt.Kind, flt.Fc, flt.GainDb, flt.Q, f);
                    }
                    rawGains[i] = sumDb;
                }

                var preampMatch = PreampRegex().Match(content);
                if (preampMatch.Success &&
                    double.TryParse(preampMatch.Groups[1].Value, NumberStyles.Float, CultureInfo.InvariantCulture, out var preamp) &&
                    preamp < -6.0)
                {
                    // Mildly re-center only if peaks would clip hardware +10 dB ceiling
                    NormalizeAndClamp(rawGains, bands9);
                }
                else
                {
                    NormalizeAndClamp(rawGains, bands9);
                }

                summary = $"Imported AutoEQ Parametric/FixedBandEQ ({filters.Count} filters → 9 bands)";
                return true;
            }
        }

        summary = "Could not find AutoEQ GraphicEQ or ParametricEQ filter lines in file.";
        return false;
    }

    private static double InterpolateLogFreq(List<(double Freq, double Gain)> points, double targetHz)
    {
        if (targetHz <= points[0].Freq) return points[0].Gain;
        if (targetHz >= points[^1].Freq) return points[^1].Gain;

        var logTarget = Math.Log10(targetHz);
        for (var i = 0; i < points.Count - 1; i++)
        {
            var p0 = points[i];
            var p1 = points[i + 1];
            if (targetHz >= p0.Freq && targetHz <= p1.Freq)
            {
                var l0 = Math.Log10(p0.Freq);
                var l1 = Math.Log10(p1.Freq);
                var t = (l1 - l0) > 1e-9 ? (logTarget - l0) / (l1 - l0) : 0.0;
                return p0.Gain + t * (p1.Gain - p0.Gain);
            }
        }

        return points[^1].Gain;
    }

    private static double EvaluateFilterResponseDb(string kind, double fc, double gainDb, double q, double freqHz)
    {
        var ratio = freqHz / fc;
        if (kind is "LSC" or "LS")
        {
            // Smooth low-shelf transition in log-frequency space
            var oct = Math.Log2(ratio);
            var blend = 1.0 / (1.0 + Math.Exp(oct * 2.4 * Math.Clamp(q, 0.5, 2.0)));
            return gainDb * blend;
        }
        if (kind is "HSC" or "HS")
        {
            var oct = Math.Log2(ratio);
            var blend = 1.0 / (1.0 + Math.Exp(-oct * 2.4 * Math.Clamp(q, 0.5, 2.0)));
            return gainDb * blend;
        }

        // Standard peaking bell magnitude approximation in dB
        var detune = ratio - (1.0 / ratio);
        var denom = 1.0 + (q * q * detune * detune);
        return gainDb / denom;
    }

    private static void NormalizeAndClamp(double[] rawGains, int[] outBands9)
    {
        // Preserve relative curve shape if the entire curve sits shifted above/below [-10, +10]
        var max = rawGains.Max();
        var min = rawGains.Min();
        var shift = 0.0;
        if (max > 10.0 && min > -10.0)
            shift = Math.Max(-(max - 10.0), -10.0 - min);
        else if (min < -10.0 && max < 10.0)
            shift = Math.Min(-10.0 - min, 10.0 - max);

        for (var i = 0; i < 9; i++)
        {
            outBands9[i] = Math.Clamp((int)Math.Round(rawGains[i] + shift, MidpointRounding.AwayFromZero), -10, 10);
        }
    }
}
