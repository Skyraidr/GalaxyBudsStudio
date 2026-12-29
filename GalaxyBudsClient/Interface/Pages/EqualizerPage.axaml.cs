using System;
using System.IO;
using System.Linq;
using Avalonia.Controls;
using Avalonia.Interactivity;
using Avalonia.Platform.Storage;
using GalaxyBudsClient.Interface.ViewModels.Pages;

namespace GalaxyBudsClient.Interface.Pages;

public partial class EqualizerPage : BasePage<EqualizerPageViewModel>
{
    public EqualizerPage()
    {
        InitializeComponent();
    }

    private async void OnCuratedPresetClicked(object? sender, RoutedEventArgs e)
    {
        if (ViewModel == null || sender is not Button { Tag: string presetName })
            return;

        var preset = ViewModel.CuratedPresets.FirstOrDefault(p =>
            string.Equals(p.Name, presetName, StringComparison.OrdinalIgnoreCase));
        if (preset != null)
        {
            await ViewModel.ApplyCustomBandsAsync(preset.Bands9, preset.Name);
        }
    }

    private async void OnImportAutoEqClicked(object? sender, RoutedEventArgs e)
    {
        var topLevel = TopLevel.GetTopLevel(this);
        if (topLevel?.StorageProvider == null || ViewModel == null)
            return;

        var files = await topLevel.StorageProvider.OpenFilePickerAsync(new FilePickerOpenOptions
        {
            Title = "Import AutoEQ GraphicEQ or ParametricEQ (.txt)",
            AllowMultiple = false,
            FileTypeFilter =
            [
                new FilePickerFileType("AutoEQ Text Profiles") { Patterns = ["*.txt"] },
                FilePickerFileTypes.All
            ]
        });

        var file = files.FirstOrDefault();
        if (file == null)
            return;

        await using var stream = await file.OpenReadAsync();
        using var reader = new StreamReader(stream);
        var content = await reader.ReadToEndAsync();
        await ViewModel.ImportAutoEqTextAsync(content, file.Name);
    }
}
