using System.Collections.ObjectModel;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Windows.ApplicationModel.DataTransfer;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private readonly List<int> _matches = [];
    private ObservableCollection<string> _historyLabels = [];
    private string _historyFilter = "";
    private readonly TextBox _query = new() { PlaceholderText = "Search completed captions" };
    private readonly TextBlock _count = Caption("");
    private readonly ListView _history = new() { Height = 266, SelectionMode = ListViewSelectionMode.Single };
    private readonly ContentControl _copyMatchesPanel = Host();
    private readonly ContentControl _copyPhrasePanel = Host();
    private readonly CheckBox _followHistory = new() { Content = "Keep latest in view", IsChecked = true };
    private readonly TextBlock _when = Note("");
    private readonly TextBlock _phrase = new() { IsTextSelectionEnabled = true, TextWrapping = TextWrapping.Wrap, FontSize = 17 };
    private readonly CheckBox _timestamps = new() { Content = "Times in TXT & copied matches", IsChecked = true };
    private readonly ComboBox _exportFormat = Choice("Caption format", "TXT", "SRT", "WebVTT");
    private readonly TextBox _filename = new() { Text = "Captions", MaxLength = 160 };
    private readonly TextBlock _exportName = Note("");
    private string Extension => _exportFormat.SelectedIndex switch { 1 => "srt", 2 => "vtt", _ => "txt" };
    private Cue? SelectedCue => _history.SelectedIndex >= 0 && _history.SelectedIndex < _matches.Count
        ? _cues[_matches[_history.SelectedIndex]] : null;

    private FrameworkElement HistoryPage()
    {
        AutomationProperties.SetName(_query, "Search caption history");
        AutomationProperties.SetName(_history, "Matching phrases");
        AutomationProperties.SetName(_filename, "New caption file name");
        _history.SelectionChanged += (_, _) => ShowPhrase();
        _followHistory.Checked += (_, _) => FollowHistory();
        _query.TextChanged += (_, _) => RebuildHistory();
        _copyMatchesPanel.Content = ActionButton("Copy matches", CopyMatchesAsync);
        _copyPhrasePanel.Content = ActionButton("Copy phrase", () => CopyTextAsync(SelectedCue?.Text));
        var selected = Card(Column(Heading("Selected phrase"), _when,
            new ScrollViewer { Content = _phrase, Height = 106 }, _copyPhrasePanel));
        var comparison = new Grid { ColumnSpacing = 14 };
        comparison.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1.25, GridUnitType.Star) });
        comparison.ColumnDefinitions.Add(new ColumnDefinition());
        Grid.SetColumn(selected, 1);
        comparison.Children.Add(_history);
        comparison.Children.Add(selected);
        _exportPanel.Content = Row(_exportFormat, _filename, IdleButton("Choose folder & export", ExportAsync, true));
        _filename.TextChanged += (_, _) => UpdateExportName();
        _exportFormat.SelectionChanged += (_, _) => UpdateExportName();
        UpdateExportName();
        RebuildHistory();
        return Column(Row(_count, _query, _copyMatchesPanel), comparison,
            Toolbar(_followHistory, Note("Search and copy stay available while listening.")),
            Card(Column(Heading("Export all captions"), _timestamps, _exportPanel, _exportName,
                Note("Stop listening to export all completed captions, regardless of search. SRT and WebVTT always include millisecond timing. Existing files are never replaced."))));
    }

    private void IndexCue(int index)
    {
        var cue = _cues[index];
        if (!cue.Text.Contains(_historyFilter, StringComparison.OrdinalIgnoreCase)) return;
        _matches.Add(index);
        _historyLabels.Add($"{Clock(cue.Start)}   {cue.Text.ReplaceLineEndings(" ")}");
    }

    private void AddCues(Cue[] cues)
    {
        int previousCount = _matches.Count;
        foreach (var cue in cues)
        {
            _cues.Add(cue);
            IndexCue(_cues.Count - 1);
        }
        UpdateHistory();
        if (_matches.Count != previousCount) FollowHistory();
    }

    private void FollowHistory()
    {
        if (_captionPage == 2 && _followHistory.IsChecked == true && _historyLabels.Count != 0)
            _history.ScrollIntoView(_historyLabels[^1]);
    }

    private void RebuildHistory()
    {
        int previous = SelectedCue == null ? -1 : _matches[_history.SelectedIndex];
        _history.SelectedIndex = -1;
        _historyFilter = _query.Text.Trim();
        _matches.Clear();
        _historyLabels = [];
        for (int i = 0; i < _cues.Count; i++) IndexCue(i);
        _history.ItemsSource = _historyLabels;
        _history.SelectedIndex = _matches.IndexOf(previous);
        UpdateHistory();
    }

    private void UpdateHistory()
    {
        _count.Text = $"{_matches.Count:N0} of {_cues.Count:N0}";
        _copyMatchesPanel.IsEnabled = _matches.Count > 0;
        if (_history.SelectedIndex < 0 && _matches.Count > 0) _history.SelectedIndex = 0;
        ShowPhrase();
    }

    private void ShowPhrase()
    {
        var cue = SelectedCue;
        _copyPhrasePanel.IsEnabled = cue != null;
        _when.Text = cue == null ? "No selection" :
            $"{Clock(cue.Start)}.{cue.Start % 1000:000} – {Clock(cue.End)}.{cue.End % 1000:000}";
        _phrase.Text = cue?.Text ?? (_cues.Count == 0
            ? "Final phrases will appear here after you start listening."
            : "No matching phrases. Try a different search.");
    }

    private Task CopyLatestAsync() => CopyTextAsync(_cues.LastOrDefault()?.Text);

    private Task CopyTextAsync(string? text)
    {
        if (string.IsNullOrEmpty(text)) throw new InvalidOperationException("Choose a completed phrase to copy.");
        var package = new DataPackage();
        package.SetText(text);
        if (!Clipboard.SetContentWithOptions(package, new ClipboardContentOptions { IsRoamable = false, IsAllowedInHistory = false }))
            throw new InvalidOperationException("Clipboard is unavailable. Try again or export a file.");
        Clipboard.Flush();
        Notify("Copied to the clipboard.", InfoBarSeverity.Success);
        return Task.CompletedTask;
    }

    private async Task CopyMatchesAsync()
    {
        if (_matches.Count == 0) throw new InvalidOperationException("No matching captions to copy.");
        bool times = _timestamps.IsChecked == true;
        string? text = _interrupted
            ? string.Concat(_matches.Select(i => (times ? $"[{Clock(_cues[i].Start)}] " : "")
                + string.Join(" ", _cues[i].Text.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries)) + "\r\n"))
            : (await CallAsync(new { op = "copy", indices = _matches.ToArray(), times })).GetString();
        await CopyTextAsync(text);
    }

    private string? ExportName()
    {
        string name = _filename.Text.Trim();
        if (name.IndexOfAny(Path.GetInvalidFileNameChars()) >= 0) return null;
        if (Path.GetExtension(name).ToLowerInvariant() is ".txt" or ".srt" or ".vtt")
            name = Path.GetFileNameWithoutExtension(name);
        if (name.Length == 0 || name.EndsWith('.')) return null;
        return $"{name}.{Extension}";
    }

    private void UpdateExportName() => _exportName.Text = ExportName() is { } file
        ? $"New file: {file}" : "Enter a new file name without a folder path.";

    private async Task ExportAsync()
    {
        if (_cues.Count == 0) throw new InvalidOperationException("No completed captions to export.");
        string format = Extension;
        string name = ExportName() ?? throw new InvalidOperationException("Enter a new file name without a folder path.");
        string? folder = await WithFloatingViewBehindAsync(OpenFolderAsync);
        if (folder == null) return;
        _status.Text = "Exporting…";
        try
        {
            var saved = await CallAsync(new
            {
                op = "export", path = Path.Combine(folder, name), count = _cues.Count,
                format, times = _timestamps.IsChecked == true
            });
            _unexported = false;
            Notify($"Saved all {_cues.Count:N0} captions to {saved.GetProperty("path").GetString()}.", InfoBarSeverity.Success);
        }
        finally { _status.Text = "Input off"; }
    }

    private async Task ClearHistoryAsync()
    {
        if (_cues.Count == 0) return;
        if (!await ConfirmCaptionAsync("Clear all history?",
            $"Remove all {_cues.Count:N0} captions and reset the clock? This includes phrases outside your current search. Exported files are unchanged.", "Clear history")) return;
        var state = await CaptionsAsync<Reading>(new { op = "clear", count = _cues.Count, consent = true });
        _history.SelectedIndex = -1;
        _matches.Clear();
        _cues.Clear();
        _query.Text = "";
        RebuildHistory();
        ApplyReading(state);
        RenderCaptions();
    }
}
