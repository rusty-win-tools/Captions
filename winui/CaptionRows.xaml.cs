using Microsoft.UI.Xaml;

namespace RustyPreview;

internal sealed record CaptionRow(int Index, long Start, long End, string Text)
{
    public string StartTime => MainWindow.PreciseClock(Start);
    public string EndTime => MainWindow.PreciseClock(End);
    public string Description => $"{StartTime} – {EndTime} · {Text}";
}

public sealed partial class CaptionRows : ResourceDictionary
{
    public CaptionRows() => InitializeComponent();
}
