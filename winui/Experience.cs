using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Windows.ApplicationModel.DataTransfer;
using Windows.Storage;
using Windows.Storage.Pickers;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private readonly List<(ScrollViewer Body, StackPanel Activity, ProgressBar Bar, TextBlock Label)> archivePages = [];
    private bool archiveBusy, checkingTarget, stoppingArchive;
    private Func<string, Task>? readArchive;
    private Func<string[], Task>? receiveSources;
    private readonly StackPanel writeReview = new() { Spacing = 10, Visibility = Visibility.Collapsed };
    private readonly StackPanel reviewPrompt = new() { Spacing = 10 };
    private readonly TextBlock reviewScope = PathLabel("");
    private readonly TextBlock reviewTarget = PathLabel("");
    private readonly TextBlock reviewFiles = RustyUi.Cell("", numeric: true);
    private readonly TextBlock reviewFolders = RustyUi.Cell("", numeric: true);
    private readonly TextBlock reviewSize = RustyUi.Cell("", numeric: true);
    private string operation = "";
    private readonly StackPanel completed = new() { Spacing = 8, Visibility = Visibility.Collapsed };
    private readonly TextBlock receipt = PathLabel("");
    private readonly List<Button> copyErrors = [];
    private string lastFailure = "";
    private Button? openZip;
    private EntryBrowser? reviewed, zipBrowser;
    private ulong approval;
    private int origin;
    private string lastOutput = "";
    private bool savedZip;

    private bool ArchiveWorking => archiveBusy || checkingTarget;

    private void BuildPages()
    {
        CanClosePreviewAsync = async () =>
        {
            if (ArchiveWorking)
            {
                if (archiveBusy && !stoppingArchive && await ConfirmAsync("Cancel archive operation?",
                    "Wait for cleanup before closing. An output already being saved may still complete.", "Stop operation"))
                    await CancelJob();
                Notify("Let the current operation finish, then close again.");
                return false;
            }
            return approval == 0 || await ConfirmAsync("Close without writing?", "The current review will be discarded.", "Close");
        };
        AddPage("Archive", "\uE8B7", ArchivePage());
        AddPage("Create ZIP", "\uE7B8", CreateZipPage());
        AddPage("Review", "\uE73A", WritePage());
        ReceivePathsAsync = ReceiveArchives;
        Root.AllowDrop = true;
        Root.DragOver += (_, args) =>
        {
            args.Handled = true;
            args.AcceptedOperation = !ArchiveWorking && !hostDialog && args.DataView.Contains(StandardDataFormats.StorageItems)
                ? DataPackageOperation.Copy : DataPackageOperation.None;
            args.DragUIOverride.Caption = hostIndex == 1 ? "Add ZIP sources" : "Open an archive or prepare ZIP sources";
        };
        Root.Drop += async (_, args) =>
        {
            args.Handled = true;
            if (ArchiveWorking || hostDialog || !args.DataView.Contains(StandardDataFormats.StorageItems)) return;
            var deferral = args.GetDeferral();
            try
            {
                var zip = hostIndex == 1;
                await GuardAsync(async () =>
                {
                    var items = await args.DataView.GetStorageItemsAsync();
                    await ReceiveArchives(items.Select(item => item.Path).ToArray(), zip || items.Any(item => item is StorageFolder));
                });
            }
            finally { deferral.Complete(); }
        };
        AddAccelerator(VirtualKey.N, VirtualKeyModifiers.Control, () => { if (!ArchiveWorking) GoTo(1); });
        AddAccelerator(VirtualKey.Escape, VirtualKeyModifiers.None, async () =>
        {
            if (archiveBusy) await GuardAsync(CancelJob);
            else if (hostIndex == 2 && !checkingTarget) GoTo(origin);
        });
    }

    private Task ReceiveArchives(string[] paths) => ReceiveArchives(paths, hostIndex == 1);

    private async Task ReceiveArchives(string[] paths, bool zip)
    {
        if (ArchiveWorking || hostDialog) { Notify("Finish the current operation first."); return; }
        if (paths.Length == 0 || paths.Any(path => string.IsNullOrWhiteSpace(path) || !Path.IsPathFullyQualified(path)))
            throw new InvalidOperationException("Choose files or folders with local paths.");
        string[] suffixes = [".zip", ".jar", ".cbz", ".7z", ".rar", ".cbr", ".tar", ".tar.gz", ".tgz", ".gz"];
        if (!zip && paths.Length == 1 && suffixes.Any(ext => paths[0].EndsWith(ext, StringComparison.OrdinalIgnoreCase)))
        {
            if (readArchive != null) await readArchive(paths[0]);
        }
        else if (receiveSources != null) await receiveSources(paths);
    }

    private void ArchiveShortcut(VirtualKey key, Func<Task> action, int? page = null, bool shift = false)
    {
        var modifiers = shift ? VirtualKeyModifiers.Control | VirtualKeyModifiers.Shift : VirtualKeyModifiers.Control;
        AddAccelerator(key, modifiers, async () =>
        {
            if (!ArchiveWorking && (page == null || hostIndex == page)) await GuardAsync(action);
        });
    }

    private async Task CancelJob()
    {
        if (!archiveBusy || stoppingArchive) return;
        stoppingArchive = true;
        await CallAsync(new { op = "cancel" });
        Notify("Cancellation requested. The current decoder may need to finish first.");
    }

    private void CopyArchivePath(string path, string message = "Path copied.")
    {
        var text = new DataPackage();
        text.SetText(path);
        bool copied = Clipboard.SetContentWithOptions(text, new ClipboardContentOptions { IsAllowedInHistory = false, IsRoamable = false });
        Notify(copied ? message : "Clipboard unavailable.");
    }

    private static string FileSize(long bytes) => bytes switch
    {
        >= 1L << 30 => $"{bytes / (double)(1L << 30):N2} GiB",
        >= 1L << 20 => $"{bytes / (double)(1L << 20):N1} MiB",
        >= 1024 => $"{bytes / 1024d:N1} KiB",
        _ => $"{bytes:N0} B"
    };

    private static Grid ArchivePair(FrameworkElement content, FrameworkElement action)
    {
        var grid = new Grid { ColumnSpacing = 12 };
        grid.ColumnDefinitions.Add(new ColumnDefinition());
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        Grid.SetColumn(action, 1);
        grid.Children.Add(content);
        grid.Children.Add(action);
        return grid;
    }

    private static TextBlock PathLabel(string text) => new()
    {
        Text = text, TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true,
        VerticalAlignment = VerticalAlignment.Center
    };

    private Grid ArchiveLayout(EntryBrowser browser, params UIElement[] cards)
    {
        var content = new StackPanel { Spacing = 12, Padding = new(0, 0, 6, 4) };
        var copy = ActionButton("Copy last error details", () =>
        {
            CopyArchivePath(lastFailure, "Error details copied.");
            return Task.CompletedTask;
        });
        copy.Visibility = Visibility.Collapsed;
        copyErrors.Add(copy);
        content.Children.Add(copy);
        foreach (var card in cards) content.Children.Add(card);
        var scroll = new ScrollViewer { Content = content, HorizontalScrollMode = ScrollMode.Disabled };
        scroll.SizeChanged += (_, args) => browser.Fit(args.NewSize.Height);
        var bar = new ProgressBar();
        var label = Caption("");
        label.VerticalAlignment = VerticalAlignment.Center;
        label.MaxLines = 2;
        label.TextWrapping = TextWrapping.Wrap;
        var cancel = ActionButton("Cancel", CancelJob);
        var activity = new StackPanel
        {
            Spacing = 6, Visibility = Visibility.Collapsed,
            Children = { ArchivePair(label, cancel), bar }
        };
        archivePages.Add((scroll, activity, bar, label));
        var layout = new Grid { RowSpacing = 8 };
        layout.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        layout.RowDefinitions.Add(new RowDefinition());
        Grid.SetRow(scroll, 1);
        layout.Children.Add(activity);
        layout.Children.Add(scroll);
        return layout;
    }

    private async Task<JsonElement> ArchiveCall(object request)
    {
        try { return await CallAsync(request); }
        catch (PreviewException error)
        {
            if (!stoppingArchive || error.Disconnected)
            {
                lastFailure = error.Message;
                foreach (var copy in copyErrors) copy.Visibility = Visibility.Visible;
            }
            throw;
        }
    }

    private async Task<JsonElement> ArchiveJob(object command, string title)
    {
        if (archiveBusy) throw new InvalidOperationException("Wait for the current operation.");
        archiveBusy = true;
        stoppingArchive = false;
        try
        {
            foreach (var page in archivePages)
            {
                page.Body.IsEnabled = false;
                page.Activity.Visibility = Visibility.Visible;
                page.Bar.IsIndeterminate = true;
                page.Label.Text = title;
            }
            await ArchiveCall(command);
            while (true)
            {
                var result = await ArchiveCall(new { op = "status" });
                if (!result.GetProperty("running").GetBoolean()) return result;
                var total = result.GetProperty("total").GetDouble();
                var done = result.GetProperty("done").GetDouble();
                foreach (var page in archivePages)
                {
                    var percent = total > 0 ? $"  ·  {Math.Clamp(done / total, 0, 1):P0}" : "";
                    page.Label.Text = $"{(stoppingArchive ? "Cancelling…" : title)}{percent}  ·  {result.GetProperty("item").GetString()}";
                    page.Bar.IsIndeterminate = total <= 0;
                    if (total > 0) page.Bar.Value = Math.Clamp(done / total * 100, 0, 100);
                }
                await Task.Delay(160);
            }
        }
        finally
        {
            archiveBusy = false;
            stoppingArchive = false;
            foreach (var page in archivePages)
            {
                page.Body.IsEnabled = true;
                page.Activity.Visibility = Visibility.Collapsed;
                page.Bar.IsIndeterminate = false;
            }
        }
    }

    private StackPanel Destination(TextBlock parent, TextBox name)
    {
        name.TextChanged += (_, _) => DiscardReview();
        var choose = ActionButton("Change", async () =>
        {
            if (await OpenFolderAsync() is string path) { DiscardReview(); parent.Text = path; }
        });
        AutomationProperties.SetName(choose, "Change parent folder");
        return new StackPanel
        {
            Spacing = 8,
            Children = { ArchivePair(Caption("Parent folder"), choose), RustyUi.Inset(parent), name }
        };
    }

    private void DiscardReview()
    {
        approval = 0;
        writeReview.Visibility = Visibility.Collapsed;
        reviewPrompt.Visibility = ShowIf(completed.Visibility != Visibility.Visible);
        operation = "";
    }

    private async Task ReviewArchive(object request, int page, string scope)
    {
        if (ArchiveWorking || reviewed == null) return;
        checkingTarget = true;
        DiscardReview();
        try
        {
            foreach (var panel in archivePages) panel.Body.IsEnabled = false;
            var plan = await ArchiveCall(request);
            var id = plan.GetProperty("id").GetUInt64();
            reviewed.Load(await ArchiveCall(new { op = "reviewed", id }));
            int count = plan.GetProperty("count").GetInt32(), files = plan.GetProperty("files").GetInt32();
            var size = FileSize(plan.GetProperty("size").GetInt64());
            reviewScope.Text = scope;
            reviewTarget.Text = plan.GetProperty("target").GetString() ?? "";
            reviewFiles.Text = $"{files:N0}";
            reviewFolders.Text = $"{count - files:N0}";
            reviewSize.Text = size;
            operation = $"{scope}\n{files:N0} files  ·  {count - files:N0} folder entries  ·  {size} expanded\n\n{reviewTarget.Text}";
            origin = page;
            approval = id;
            reviewPrompt.Visibility = Visibility.Collapsed;
            writeReview.Visibility = Visibility.Visible;
            GoTo(2);
            archivePages[2].Body.ChangeView(null, 0, null);
        }
        finally
        {
            foreach (var panel in archivePages) panel.Body.IsEnabled = true;
            checkingTarget = false;
        }
    }

    private async Task CommitArchive()
    {
        if (ArchiveWorking || approval == 0) return;
        string action = origin == 0 ? "Extract" : "Create ZIP";
        if (!await ConfirmAsync(action, $"{operation}\n\nAll reviewed paths are included, even if filtered. Existing files and folders are never replaced.", action)) return;
        var id = approval;
        var description = operation;
        DiscardReview();
        var result = await ArchiveJob(new { op = "commit", id }, action);
        lastOutput = result.GetProperty("target").GetString() ?? "";
        savedZip = origin == 1;
        if (openZip != null) openZip.Visibility = ShowIf(savedZip);
        receipt.Text = description;
        reviewPrompt.Visibility = Visibility.Collapsed;
        completed.Visibility = Visibility.Visible;
        GoTo(2);
        archivePages[2].Body.ChangeView(null, 0, null);
        Notify($"Created {lastOutput}", InfoBarSeverity.Success);
    }

    private async Task RevealArchive()
    {
        if (!savedZip)
        {
            var folder = await StorageFolder.GetFolderFromPathAsync(lastOutput);
            if (!await Launcher.LaunchFolderAsync(folder)) Notify("Windows could not show this folder.");
            return;
        }
        var file = await StorageFile.GetFileFromPathAsync(lastOutput);
        var options = new FolderLauncherOptions();
        options.ItemsToSelect.Add(file);
        if (!await Launcher.LaunchFolderAsync(await file.GetParentAsync(), options)) Notify("Windows could not show the new ZIP.");
    }

    private Grid WritePage()
    {
        reviewed = new EntryBrowser(this, false);
        var back = ActionButton("Back", () => { GoTo(origin); return Task.CompletedTask; });
        reviewPrompt.Children.Add(RustyUi.Empty("\uE73A", "Nothing to write yet",
            "Choose a destination for your extraction or ZIP, then review the paths before writing."));
        reviewPrompt.Children.Add(RustyUi.Toolbar(
            ActionButton("Inspect archive", () => { GoTo(0); return Task.CompletedTask; }),
            ActionButton("Create ZIP", () => { GoTo(1); return Task.CompletedTask; })));
        var write = ActionButton("Confirm and write…", CommitArchive, true);
        ToolTipService.SetToolTip(write, "Confirm and write (Ctrl+Enter)");
        var cancel = ActionButton("Cancel review", async () =>
        {
            DiscardReview();
            await CallAsync(new { op = "cancel" });
            GoTo(origin);
        });
        var paths = Card(new StackPanel { Spacing = 10, Children = { Heading("Paths to write"), reviewed.View } });
        var summary = Card(new StackPanel
        {
            Spacing = 10,
            Children =
            {
                ArchivePair(Heading("Destination"), back), RustyUi.Inset(reviewTarget), reviewScope,
                RustyUi.Cells((Caption("Files"), 1), (reviewFiles, 1)),
                RustyUi.Cells((Caption("Folder entries"), 1), (reviewFolders, 1)),
                RustyUi.Cells((Caption("Expanded"), 1), (reviewSize, 1)),
                PathLabel("Filtering does not change what will be written. Existing paths are never replaced."),
                RustyUi.Toolbar(write, cancel)
            }
        });
        summary.VerticalAlignment = VerticalAlignment.Top;
        writeReview.Children.Add(RustyUi.Pair(paths, summary, 800, 1.8));
        openZip = ActionButton("Open ZIP", () => savedZip && readArchive != null ? readArchive(lastOutput) : Task.CompletedTask);
        completed.Children.Add(ArchivePair(Heading("Last completed operation"), ActionButton("Dismiss", () =>
        {
            completed.Visibility = Visibility.Collapsed;
            reviewPrompt.Visibility = ShowIf(approval == 0);
            return Task.CompletedTask;
        })));
        completed.Children.Add(receipt);
        completed.Children.Add(RustyUi.Toolbar(openZip, ActionButton("Show in Explorer", RevealArchive),
            ActionButton("Copy output path", () => { CopyArchivePath(lastOutput); return Task.CompletedTask; })));
        ArchiveShortcut(VirtualKey.Enter, CommitArchive, 2);
        return ArchiveLayout(reviewed, reviewPrompt, writeReview, completed);
    }

    private Grid ArchivePage()
    {
        var browser = new EntryBrowser(this, true);
        var empty = RustyUi.Empty("\uE8B7", "Inspect an archive",
            "Drop a ZIP, RAR, 7z, TAR or TAR.GZ file here to browse and test its contents. Drop multiple files to prepare a ZIP instead.");
        var archive = PathLabel("");
        var facts = new Border();
        var parent = PathLabel("");
        var folder = new TextBox { Header = "New folder name", MaxLength = 255 };
        var details = new StackPanel { Visibility = Visibility.Collapsed, Spacing = 12 };
        var test = ActionButton("Test integrity", async () =>
        {
            await ArchiveJob(new { op = "test" }, "Testing all entries");
            Notify($"Test passed. {browser.Count:N0} entries decoded. Plain TAR checks headers only. This is not a safety scan.", InfoBarSeverity.Success);
        });
        var extract = new StackPanel { Spacing = 10 };
        var extractCard = Card(extract);
        extractCard.VerticalAlignment = VerticalAlignment.Top;
        var tools = new Border { Visibility = Visibility.Collapsed };
        async Task Read(string path)
        {
            if ((browser.Checked.Count > 0 || approval != 0) && !await ConfirmAsync("Open another archive?", "Your current checks and destination review will be cleared.", "Open")) return;
            var result = await ArchiveJob(new { op = "open", path }, "Checking archive");
            DiscardReview();
            GoTo(0);
            archive.Text = path;
            facts.Child = RustyUi.Toolbar(
                RustyUi.Badge(result.GetProperty("format").GetString() ?? ""),
                RustyUi.Badge($"{FileSize(result.GetProperty("packed").GetInt64())} packed"),
                RustyUi.Badge($"{FileSize(result.GetProperty("size").GetInt64())} expanded"));
            parent.Text = Path.GetDirectoryName(path) ?? "";
            folder.Text = Path.GetFileNameWithoutExtension(path);
            if (folder.Text.EndsWith(".tar", StringComparison.OrdinalIgnoreCase))
                folder.Text = Path.GetFileNameWithoutExtension(folder.Text);
            browser.Load(result);
            test.IsEnabled = browser.Count > 0;
            extractCard.Visibility = ShowIf(browser.Count > 0);
            tools.Visibility = Visibility.Visible;
            empty.Visibility = Visibility.Collapsed;
            details.Visibility = Visibility.Visible;
            archivePages[0].Body.ChangeView(null, 0, null);
        }
        readArchive = Read;
        async Task Browse()
        {
            var path = await OpenFileAsync(".zip", ".rar", ".7z", ".tar", ".gz", ".tgz", ".jar", ".cbz", ".cbr", "*");
            if (path != null) await Read(path);
        }
        var open = ActionButton("Open archive", Browse, true);
        ToolTipService.SetToolTip(open, "Open archive (Ctrl+O)");
        var close = ActionButton("Close archive", async () =>
        {
            if (browser.Checked.Count > 0 && !await ConfirmAsync("Close archive?", "The current checks will be cleared.", "Close")) return;
            await CallAsync(new { op = "closeArchive" });
            DiscardReview();
            tools.Visibility = details.Visibility = Visibility.Collapsed;
            empty.Visibility = Visibility.Visible;
            archive.Text = "";
            browser.Clear();
        });
        tools.Child = RustyUi.Toolbar(test, close);
        Task Extract(bool all, int? single = null, string entry = "") => ReviewArchive(new
        {
            op = "previewExtract", parent = parent.Text, name = folder.Text, all,
            selected = all ? Array.Empty<int>() : single.HasValue ? [single.Value] : browser.Checked.ToArray()
        }, 0, all ? "Entire archive, including filtered items" : single.HasValue ? $"Only {entry} and its contents" : "Checked entries, including hidden checks and folder contents");
        browser.Extract = (index, path) => Extract(false, index, path);
        ArchiveShortcut(VirtualKey.O, Browse);
        ArchiveShortcut(VirtualKey.E, () => details.Visibility == Visibility.Visible ? Extract(browser.Checked.Count == 0) : Browse(), 0);
        ArchiveShortcut(VirtualKey.F, () =>
        {
            if (hostIndex == 0) browser.FocusFilter();
            else if (hostIndex == 1) zipBrowser?.FocusFilter();
            else if (hostIndex == 2) reviewed?.FocusFilter();
            return Task.CompletedTask;
        });
        ArchiveShortcut(VirtualKey.A, () =>
        {
            if (FocusManager.GetFocusedElement(Root.XamlRoot) is TextBox text) text.SelectAll();
            else if (hostIndex == 0 && details.Visibility == Visibility.Visible) browser.CheckFiltered();
            return Task.CompletedTask;
        });
        var selected = ActionButton("Review selected", () => Extract(false), true);
        var allEntries = ActionButton("Review all", () => Extract(true));
        var normalStyle = allEntries.Style;
        browser.ChecksChanged = count =>
        {
            selected.IsEnabled = count > 0;
            selected.Content = count == 0 ? "Review selected" : $"Review {count:N0} checked";
            allEntries.Style = count == 0 ? selected.Style : normalStyle;
        };
        extract.Children.Add(Heading("Extract to a new folder"));
        extract.Children.Add(Destination(parent, folder));
        extract.Children.Add(RustyUi.Toolbar(selected, allEntries));
        var contents = Card(new StackPanel { Spacing = 10, Children = { Heading("Contents"), browser.View } });
        details.Children.Add(RustyUi.Pair(archive, facts, 740, 1.45));
        details.Children.Add(RustyUi.Pair(contents, extractCard, 810, 1.9));
        return ArchiveLayout(browser, RustyUi.Toolbar(open, tools), empty, details);
    }

    private Grid CreateZipPage()
    {
        var browser = zipBrowser = new EntryBrowser(this, false);
        var roots = new List<string>();
        var sources = new ListView { MaxHeight = 112, SelectionMode = ListViewSelectionMode.Extended, Visibility = Visibility.Collapsed };
        AutomationProperties.SetName(sources, "Source files and folders");
        var sourceTitle = Heading("Sources");
        var empty = RustyUi.Empty("\uE7B8", "Add files or drop folders here",
            "Folder structure and empty folders are included. Review your ZIP before writing it with Ctrl+S.");
        var manage = new Border { Visibility = Visibility.Collapsed };
        var output = new StackPanel { Visibility = Visibility.Collapsed, Spacing = 12 };
        var parent = PathLabel("");
        var name = new TextBox { Header = "New ZIP file name", Text = "Archive.zip", MaxLength = 255 };
        var suggested = name.Text;
        var compress = new ToggleSwitch { Header = "Compression", OnContent = "Deflate", OffContent = "Store only", IsOn = true };
        async Task Prepare(IEnumerable<string> paths)
        {
            var result = await ArchiveJob(new { op = "prepare", roots = paths.ToArray() }, "Checking sources");
            DiscardReview();
            GoTo(1);
            roots = result.GetProperty("roots").EnumerateArray().Select(x => x.GetString() ?? "").ToList();
            sourceTitle.Text = roots.Count == 0 ? "Sources" : $"Sources · {roots.Count:N0}";
            empty.Visibility = ShowIf(roots.Count == 0);
            manage.Visibility = sources.Visibility = ShowIf(roots.Count != 0);
            sources.Items.Clear();
            foreach (var root in roots)
            {
                var copy = new MenuFlyoutItem { Text = "Copy source path" };
                copy.Click += (_, _) => CopyArchivePath(root);
                var remove = new MenuFlyoutItem { Text = "Remove from ZIP" };
                remove.Click += async (_, _) => await GuardAsync(() => Prepare(roots.Where(path => path != root)));
                var item = new ListViewItem
                {
                    Style = StyleFor("ResultItem"), Tag = root, Content = RustyUi.Cell(root),
                    ContextFlyout = new MenuFlyout { Items = { copy, remove } }
                };
                ToolTipService.SetToolTip(item, root);
                AutomationProperties.SetName(item, root);
                sources.Items.Add(item);
            }
            sources.SelectedIndex = roots.Count - 1;
            if (name.Text == suggested)
            {
                suggested = roots.Count == 1 ? $"{Path.GetFileNameWithoutExtension(roots[0])}.zip" : "Archive.zip";
                name.Text = suggested;
            }
            if (roots.Count == 0) parent.Text = "";
            if (roots.Count > 0 && parent.Text.Length == 0) parent.Text = Path.GetDirectoryName(roots[0]) ?? "";
            browser.Load(result);
            output.Visibility = roots.Count == 0 ? Visibility.Collapsed : Visibility.Visible;
        }
        receiveSources = paths => Prepare(roots.Concat(paths));
        async Task AddFiles()
        {
            var picker = new FileOpenPicker();
            WinRT.Interop.InitializeWithWindow.Initialize(picker, Hwnd);
            picker.FileTypeFilter.Add("*");
            var files = await picker.PickMultipleFilesAsync();
            if (files.Count > 0) await Prepare(roots.Concat(files.Select(file => file.Path)));
        }
        async Task AddFolders()
        {
            var picker = new Microsoft.Windows.Storage.Pickers.FolderPicker(AppWindow.Id);
            var folders = await picker.PickMultipleFoldersAsync();
            if (folders.Count > 0) await Prepare(roots.Concat(folders.Select(folder => folder.Path)));
        }
        async Task RemoveSources()
        {
            var selected = sources.SelectedItems.Cast<ListViewItem>().Select(item => (string)item.Tag).ToHashSet();
            if (selected.Count == 0) { Notify("Select one or more sources to remove."); return; }
            await Prepare(roots.Where(path => !selected.Contains(path)));
        }
        sources.KeyDown += async (_, args) =>
        {
            if (args.Key != VirtualKey.Delete || ArchiveWorking) return;
            args.Handled = true;
            await GuardAsync(RemoveSources);
        };
        Task Save() => ReviewArchive(new
        {
            op = "previewZip", parent = parent.Text, name = name.Text, compress = compress.IsOn
        }, 1, compress.IsOn ? "All sources · Deflate" : "All sources · Store only");
        compress.Toggled += (_, _) => DiscardReview();
        ArchiveShortcut(VirtualKey.S, Save, 1);
        ArchiveShortcut(VirtualKey.O, AddFiles, 1, true);
        ArchiveShortcut(VirtualKey.R, () => Prepare(roots), 1);
        manage.Child = RustyUi.Toolbar(
            ActionButton("Remove", RemoveSources),
            ActionButton("Refresh", () => Prepare(roots)),
            ActionButton("Clear", () => Prepare(Array.Empty<string>())));
        var commands = RustyUi.Toolbar(ActionButton("Add files", AddFiles, true), ActionButton("Add folders", AddFolders), manage);
        var contents = Card(new StackPanel { Spacing = 10, Children = { Heading("ZIP contents"), browser.View } });
        var review = ActionButton("Review ZIP", Save, true);
        ToolTipService.SetToolTip(review, "Review ZIP (Ctrl+S)");
        var destination = Card(new StackPanel
        {
            Spacing = 10,
            Children = { Heading("Destination"), Destination(parent, name), compress, review }
        });
        destination.VerticalAlignment = VerticalAlignment.Top;
        output.Children.Add(RustyUi.Pair(contents, destination, 800, 1.9));
        return ArchiveLayout(browser, Card(new StackPanel
        {
            Spacing = 8,
            Children = { RustyUi.Pair(sourceTitle, commands, 645, .32), empty, sources }
        }), output);
    }

    private sealed class EntryBrowser
    {
        private sealed record Entry(int Index, string Path, bool Directory, long Size, long? Packed);
        private const int PerPage = 80;
        private readonly ListView list = new() { MaxHeight = 300 };
        private readonly TextBox query = new() { PlaceholderText = "Filter paths" };
        private readonly ComboBox order = new() { Items = { "Original order", "Path A–Z", "Largest first" }, SelectedIndex = 0 };
        private readonly TextBlock summary = Caption("");
        private readonly TextBlock detail = PathLabel("");
        private readonly Border header = RustyUi.Inset(new Grid());
        private readonly Border empty = new();
        private readonly Button previous = IconButton("\uE76B", "Previous page");
        private readonly Button next = IconButton("\uE76C", "Next page");
        private readonly bool selectable;
        private readonly MainWindow window;
        private Entry[] entries = [], filtered = [];
        private int page;
        private long total;
        private bool updating, showPacked;
        public int Count => entries.Length;
        public HashSet<int> Checked { get; } = [];
        public Action<int>? ChecksChanged { get; set; }
        public Func<int, string, Task>? Extract { get; set; }
        public StackPanel View { get; } = new() { Spacing = 8 };

        public EntryBrowser(MainWindow window, bool selectable)
        {
            this.selectable = selectable;
            this.window = window;
            list.SelectionMode = selectable ? ListViewSelectionMode.Multiple : ListViewSelectionMode.Single;
            AutomationProperties.SetName(query, "Filter entry paths");
            AutomationProperties.SetName(order, "Entry sort order");
            AutomationProperties.SetName(list, selectable ? "Archive entries" : "Planned entries");
            ToolTipService.SetToolTip(query, "Filter entry paths (Ctrl+F)");
            summary.TextWrapping = TextWrapping.Wrap;
            summary.VerticalAlignment = VerticalAlignment.Center;
            header.Padding = new(selectable ? 44 : 8, 6, 8, 6);
            previous.Click += (_, _) => { if (page > 0) { page--; Display(); } };
            next.Click += (_, _) => { if ((page + 1) * PerPage < filtered.Length) { page++; Display(); } };
            View.Children.Add(ArchivePair(query, order));
            View.Children.Add(ArchivePair(summary, RustyUi.Toolbar(previous, next)));
            View.Children.Add(header);
            View.Children.Add(list);
            View.Children.Add(empty);
            Button Command(string text, Action action) => window.ActionButton(text, () => { action(); return Task.CompletedTask; });
            if (selectable)
            {
                View.Children.Add(RustyUi.Toolbar(
                    Command("Check filtered", CheckFiltered),
                    Command("Uncheck filtered", () =>
                    {
                        window.DiscardReview();
                        Checked.ExceptWith(filtered.Select(e => e.Index));
                        Display();
                    }),
                    Command("Clear checks", () => { window.DiscardReview(); Checked.Clear(); Display(); })));
            }
            View.Children.Add(detail);
            query.TextChanged += (_, _) => Filter();
            order.SelectionChanged += (_, _) => Filter();
            list.SelectionChanged += (_, changes) =>
            {
                if (updating) return;
                if (selectable) window.DiscardReview();
                foreach (ListViewItem item in changes.RemovedItems)
                    if (item.Tag is Entry removed) Checked.Remove(removed.Index);
                if (list.SelectedItems.Count == 0) detail.Text = SelectionHint;
                foreach (ListViewItem item in changes.AddedItems)
                {
                    if (item.Tag is not Entry entry) continue;
                    if (selectable) Checked.Add(entry.Index);
                    detail.Text = entry.Path + (entry.Directory ? "  ·  Folder" : $"  ·  {FileSize(entry.Size)}")
                        + (entry.Packed is long packed ? $"  ·  {FileSize(packed)} packed" : "");
                }
                UpdateSummary();
            };
        }

        public void Fit(double height) => list.MaxHeight = Math.Clamp(height - 335, 185, 700);

        private string SelectionHint => selectable
            ? "Checking a folder includes all its contents, even when filtered."
            : "Select a path to inspect its planned location.";

        private Grid Columns(string path, string type, string packed, string size, bool titles = false)
        {
            var name = RustyUi.Cell(path, muted: titles);
            var kind = RustyUi.Cell(type, muted: true);
            var expanded = RustyUi.Cell(size, numeric: true, muted: titles);
            return showPacked
                ? RustyUi.Cells((name, 2.6), (kind, .85), (RustyUi.Cell(packed, numeric: true, muted: true), 1.25), (expanded, 1.25))
                : RustyUi.Cells((name, 3), (kind, .9), (expanded, 1.15));
        }

        public void FocusFilter()
        {
            query.Focus(FocusState.Programmatic);
            query.SelectAll();
        }

        public void CheckFiltered()
        {
            window.DiscardReview();
            Checked.UnionWith(filtered.Select(e => e.Index));
            Display();
        }

        public void Load(JsonElement data)
        {
            Checked.Clear();
            entries = data.GetProperty("items").EnumerateArray().Select((item, i) =>
                new Entry(i, item.GetProperty("path").GetString() ?? "", item.GetProperty("directory").GetBoolean(),
                    item.GetProperty("size").GetInt64(), item.GetProperty("packed").ValueKind == JsonValueKind.Number
                        ? item.GetProperty("packed").GetInt64() : null)).ToArray();
            total = entries.Sum(e => e.Size);
            showPacked = entries.Any(e => e.Packed != null);
            header.Child = Columns("Path", "Type", "Packed", "Size", true);
            query.Text = "";
            Filter();
        }

        public void Clear()
        {
            entries = [];
            total = 0;
            Checked.Clear();
            query.Text = "";
            Filter();
        }

        private void Filter()
        {
            var match = query.Text.Trim();
            var shown = entries.Where(e => e.Path.Contains(match, StringComparison.OrdinalIgnoreCase));
            filtered = (order.SelectedIndex switch
            {
                1 => shown.OrderBy(e => e.Path, StringComparer.OrdinalIgnoreCase),
                2 => shown.OrderByDescending(e => e.Size),
                _ => shown
            }).ToArray();
            page = 0;
            Display();
        }

        private void UpdateSummary()
        {
            var first = filtered.Length == 0 ? 0 : page * PerPage + 1;
            var last = Math.Min((page + 1) * PerPage, filtered.Length);
            var range = filtered.Length == entries.Length ? "" : $"{filtered.Length:N0} matches of ";
            var shown = filtered.Length > PerPage ? $"{first:N0}–{last:N0} / " : "";
            summary.Text = $"{shown}{range}{entries.Length:N0} entries  ·  {FileSize(total)}"
                + (selectable ? $"  ·  {Checked.Count:N0} checked" : "");
            ChecksChanged?.Invoke(Checked.Count);
        }

        private void Display()
        {
            updating = true;
            list.Items.Clear();
            detail.Text = SelectionHint;
            previous.IsEnabled = page > 0;
            next.IsEnabled = (page + 1) * PerPage < filtered.Length;
            previous.Visibility = next.Visibility = ShowIf(filtered.Length > PerPage);
            header.Visibility = list.Visibility = detail.Visibility = ShowIf(filtered.Length > 0);
            empty.Visibility = ShowIf(filtered.Length == 0);
            if (filtered.Length == 0)
                empty.Child = entries.Length == 0
                    ? RustyUi.Empty("\uE8B7", "No entries", "This archive contains no files or folders.")
                    : RustyUi.Empty("\uE721", "No matching paths", "Clear the filter or try part of a folder or file name.");
            foreach (var entry in filtered.Skip(page * PerPage).Take(PerPage))
            {
                string extension = Path.GetExtension(entry.Path).TrimStart('.');
                string type = entry.Directory ? "Folder" : extension.Length is > 0 and <= 7 ? extension.ToUpperInvariant() : "File";
                string packed = !entry.Directory && entry.Packed is long compressed ? FileSize(compressed) : "—";
                string size = entry.Directory ? "—" : FileSize(entry.Size);
                var item = new ListViewItem
                {
                    Tag = entry, Style = StyleFor("ResultItem"), Padding = new(8, 3, 8, 3),
                    Content = Columns(entry.Path, type, packed, size)
                };
                var menu = new MenuFlyout();
                if (Extract is { } extract)
                {
                    var one = new MenuFlyoutItem { Text = "Extract this entry…" };
                    one.Click += async (_, _) => await window.GuardAsync(() => extract(entry.Index, entry.Path));
                    item.DoubleTapped += async (_, args) =>
                    {
                        args.Handled = true;
                        await window.GuardAsync(() => extract(entry.Index, entry.Path));
                    };
                    menu.Items.Add(one);
                }
                var copy = new MenuFlyoutItem { Text = "Copy entry path" };
                copy.Click += (_, _) => window.CopyArchivePath(entry.Path);
                menu.Items.Add(copy);
                item.ContextFlyout = menu;
                var description = $"{entry.Path}, {type}" + (entry.Directory ? "" : $", {size}")
                    + (packed != "—" ? $", {packed} packed" : "");
                ToolTipService.SetToolTip(item, description);
                AutomationProperties.SetName(item, description);
                list.Items.Add(item);
                if (Checked.Contains(entry.Index)) item.IsSelected = true;
            }
            updating = false;
            UpdateSummary();
        }
    }
}
