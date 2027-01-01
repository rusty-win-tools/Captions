using System.Collections.ObjectModel;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Windows.ApplicationModel.DataTransfer;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private ObservableCollection<CaptionRow> _matches = [];
    private string _historyFilter = "";
    private readonly TextBox _query = new() { PlaceholderText = "Search captions (Ctrl+F)" };
    private readonly TextBlock _count = RustyUi.Cell("", numeric: true, muted: true);
    private readonly ListView _history = new() { Height = 250, SelectionMode = ListViewSelectionMode.Single };
    private readonly ContentControl _results = Host();
    private readonly ContentControl _selection = Host();
    private readonly Border _emptyHistory = RustyUi.Empty("\uE720", "No completed captions",
        "Start listening on Live. Final phrases appear here as they arrive.");
    private readonly Border _emptyMatches = RustyUi.Empty("\uE721", "No matching captions",
        "Change or clear the search to see other phrases. Export still includes the full history.");
    private readonly ContentControl _copyMatchesPanel = Host();
    private readonly CheckBox _followHistory = new() { Content = "Keep latest in view", IsChecked = true };
    private readonly TextBlock _startTime = RustyUi.Cell("", numeric: true);
    private readonly TextBlock _endTime = RustyUi.Cell("", numeric: true);
    private readonly TextBlock _phrase = new() { IsTextSelectionEnabled = true, TextWrapping = TextWrapping.Wrap, FontSize = 17 };
    private readonly CheckBox _timestamps = new() { Content = "Times in TXT & copied matches", IsChecked = true };
    private readonly ComboBox _exportFormat = Choice("Format", "TXT", "SRT", "WebVTT");
    private readonly TextBox _filename = new() { Header = "File name", Text = "Captions", MaxLength = 160 };
    private readonly TextBlock _exportName = Note("");
    private readonly ContentControl _exportAction = Host();
    private string Extension => _exportFormat.SelectedIndex switch { 1 => "srt", 2 => "vtt", _ => "txt" };
    private CaptionRow? SelectedCue => _history.SelectedItem as CaptionRow;
    internal static string PreciseClock(long milliseconds) => $"{Clock(milliseconds)}.{milliseconds % 1000:000}";

    private FrameworkElement HistoryPage()
    {
        AutomationProperties.SetName(_query, "Search caption history");
        AutomationProperties.SetName(_history, "Matching phrases");
        AutomationProperties.SetName(_filename, "New caption file name");
        _history.ItemTemplate = (DataTemplate)new CaptionRows()["CaptionEntry"];
        _history.ItemContainerStyle = StyleFor("ResultItem");
        var phraseView = new ScrollViewer { Content = _phrase, MaxHeight = 138 };
        _history.SelectionChanged += (_, _) =>
        {
            ShowPhrase();
            phraseView.ChangeView(null, 0, null, true);
        };
        _followHistory.Checked += (_, _) => FollowHistory();
        _query.TextChanged += (_, _) => RebuildHistory();
        _copyMatchesPanel.Content = ActionButton("Copy matches", CopyMatchesAsync);
        var filters = Column(RustyUi.Cells((_query, 2.3), (_count, 1)),
            RustyUi.Toolbar(_followHistory, _copyMatchesPanel));
        var results = Card(_history);
        results.Padding = new Thickness(4);
        _results.Content = results;
        var table = Column(filters, _results, _emptyHistory, _emptyMatches);
        var times = RustyUi.Cells(
            (Column(RustyUi.Cell("Start", numeric: true, muted: true), _startTime), 1),
            (Column(RustyUi.Cell("End", numeric: true, muted: true), _endTime), 1));
        _selection.Content = Card(Column(Heading("Selected phrase"), times, RustyUi.Inset(phraseView),
            ActionButton("Copy phrase", () => CopyTextAsync(SelectedCue?.Text))));
        _exportAction.Content = IdleButton("Choose folder & export", ExportAsync, true);
        ToolTipService.SetToolTip(_exportAction, "Export all completed captions (Ctrl+E)");
        _exportPanel.Content = Column(RustyUi.Pair(_exportFormat, _filename, 250, .66), _exportAction);
        _filename.TextChanged += (_, _) => UpdateExportName();
        _exportFormat.SelectionChanged += (_, _) => UpdateExportName();
        UpdateExportName();
        RebuildHistory();
        var export = Card(Column(Heading("Export all captions"), _timestamps, _exportPanel, _exportName,
            Note("Stop listening to export the full history, regardless of search. SRT and WebVTT always include millisecond timing. Existing files are never replaced.")));
        const double split = 712;
        var scroll = new ScrollViewer { Content = RustyUi.Pair(table, Column(_selection, export), split, 1.28) };
        void SizeHistory()
        {
            bool narrow = scroll.ActualWidth < split;
            double height = scroll.ActualHeight;
            _history.Height = Math.Max(165, narrow ? height * .5 : height - filters.ActualHeight - 22);
            phraseView.MaxHeight = Math.Max(90, narrow ? height * .35 : height - 485);
        }
        scroll.SizeChanged += (_, _) => SizeHistory();
        filters.SizeChanged += (_, _) => SizeHistory();
        return scroll;
    }

    private void IndexCue(int index)
    {
        var cue = _cues[index];
        if (!cue.Text.Contains(_historyFilter, StringComparison.OrdinalIgnoreCase)) return;
        _matches.Add(new(index, cue.Start, cue.End, cue.Text));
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
        if (_captionPage == 2 && _followHistory.IsChecked == true && _matches.Count != 0)
            _history.ScrollIntoView(_matches[^1]);
    }

    private void RebuildHistory()
    {
        int previous = SelectedCue?.Index ?? -1;
        _history.SelectedIndex = -1;
        _historyFilter = _query.Text.Trim();
        _matches = [];
        for (int i = 0; i < _cues.Count; i++) IndexCue(i);
        _history.ItemsSource = _matches;
        if (previous >= 0) _history.SelectedItem = _matches.FirstOrDefault(row => row.Index == previous);
        UpdateHistory();
    }

    private void UpdateHistory()
    {
        _count.Text = $"{_matches.Count:N0} of {_cues.Count:N0}";
        _copyMatchesPanel.IsEnabled = _matches.Count > 0;
        _results.Visibility = ShowIf(_matches.Count > 0);
        _emptyHistory.Visibility = ShowIf(_cues.Count == 0);
        _emptyMatches.Visibility = ShowIf(_cues.Count > 0 && _matches.Count == 0);
        if (_history.SelectedIndex < 0 && _matches.Count > 0) _history.SelectedIndex = 0;
        ShowPhrase();
    }

    private void ShowPhrase()
    {
        var cue = SelectedCue;
        _selection.Visibility = ShowIf(cue != null);
        _startTime.Text = cue?.StartTime ?? "";
        _endTime.Text = cue?.EndTime ?? "";
        _phrase.Text = cue?.Text ?? "";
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
            ? string.Concat(_matches.Select(row => (times ? $"[{Clock(row.Start)}] " : "")
                + string.Join(" ", row.Text.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries)) + "\r\n"))
            : (await CallAsync(new { op = "copy", indices = _matches.Select(row => row.Index).ToArray(), times })).GetString();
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

    private void UpdateExportName()
    {
        string? file = ExportName();
        _exportAction.IsEnabled = file != null;
        _exportName.Text = file != null ? $"New file: {file}" : "Enter a new file name without a folder path.";
    }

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
            ShowSessionSummary();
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
