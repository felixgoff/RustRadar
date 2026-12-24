// The Windows interface: WinUI 3 in two XAML islands over the map's window, a pane along the left
// and the map's buttons at the right. Made from the document crates/app/src/native.rs hands over
// (`Model::document`), whose `Model::action` takes the commands sent back. Built by build.ps1 into
// winui\rustradar_native.dll, which native.rs loads; if anything here fails, the interface Rust
// draws stays.

#include <windows.h>
#undef GetCurrentTime
#include <commctrl.h>
#include <unknwn.h>

#include <functional>
#include <string>
#include <vector>

#include <Microsoft.UI.Dispatching.Interop.h>
#include <winrt/Microsoft.UI.Content.h>
#include <winrt/Microsoft.UI.Dispatching.h>
#include <winrt/Microsoft.UI.Interop.h>
#include <winrt/Microsoft.UI.Xaml.Automation.h>
#include <winrt/Microsoft.UI.Xaml.Controls.Primitives.h>
#include <winrt/Microsoft.UI.Xaml.Controls.h>
#include <winrt/Microsoft.UI.Xaml.Hosting.h>
#include <winrt/Microsoft.UI.Xaml.Input.h>
#include <winrt/Microsoft.UI.Xaml.Interop.h>
#include <winrt/Microsoft.UI.Xaml.Markup.h>
#include <winrt/Microsoft.UI.Xaml.Media.Imaging.h>
#include <winrt/Microsoft.UI.Xaml.Media.h>
#include <winrt/Microsoft.UI.Xaml.XamlTypeInfo.h>
#include <winrt/Microsoft.UI.Xaml.h>
#include <winrt/Microsoft.Windows.ApplicationModel.Resources.h>
#include <winrt/Windows.Data.Json.h>
#include <winrt/Windows.Foundation.Collections.h>
#include <winrt/Windows.Foundation.h>
#include <winrt/Windows.Graphics.h>
#include <winrt/Windows.Storage.Streams.h>
#include <winrt/Windows.UI.Xaml.Interop.h>
#include <winrt/Windows.Web.Http.Headers.h>
#include <winrt/Windows.Web.Http.h>

using namespace winrt;
using namespace winrt::Microsoft::UI::Xaml;
using namespace winrt::Microsoft::UI::Xaml::Controls;
using winrt::Microsoft::UI::Xaml::Automation::AutomationProperties;
using winrt::Microsoft::UI::Xaml::Hosting::DesktopWindowXamlSource;
using winrt::Windows::Data::Json::JsonArray;
using winrt::Windows::Data::Json::JsonObject;
using winrt::Windows::Data::Json::JsonValue;
using winrt::Windows::Data::Json::JsonValueType;
using winrt::Windows::Foundation::IInspectable;

namespace {

using Send = void (*)(const char*);

constexpr int PANE = 360;     // the pane's width
constexpr int BUTTONS = 48;   // the buttons' column
constexpr int BUTTONS_H = 268;

std::wstring g_folder;  // this library's, with WinUI's own beside it

void log(const char* what) {
    OutputDebugStringA(what);
    fprintf(stderr, "native interface: %s\n", what);
}

/// WinUI's classes are found through this library's manifest (build.ps1), not a system-wide
/// installation: XAML's threads and windows inherit the context they are made in.
struct Context {
    ULONG_PTR cookie{};
    bool active = false;
    Context() {
        static HANDLE context = [] {
            auto manifest = g_folder + L"\\winui.manifest";
            ACTCTXW info{sizeof(info)};
            info.lpSource = manifest.c_str();
            info.dwFlags = ACTCTX_FLAG_ASSEMBLY_DIRECTORY_VALID;
            info.lpAssemblyDirectory = g_folder.c_str();
            return CreateActCtxW(&info);
        }();
        if (context == INVALID_HANDLE_VALUE) throw_last_error();
        active = ActivateActCtx(context, &cookie);
    }
    ~Context() {
        if (active) DeactivateActCtx(0, cookie);
    }
};

/// The application XAML needs: WinUI's control styles and their types.
struct App : ApplicationT<App, Markup::IXamlMetadataProvider> {
    App() {
        // WinUI's resources, beside this library rather than beside the .exe
        ResourceManagerRequested([](auto&&, ResourceManagerRequestedEventArgs const& args) {
            args.CustomResourceManager(winrt::Microsoft::Windows::ApplicationModel::Resources::ResourceManager(g_folder + L"\\resources.pri"));
        });
        // an error in the interface is no reason to end the app
        UnhandledException([](auto&&, UnhandledExceptionEventArgs const& args) {
            log((to_string(args.Message()) + " " + std::to_string(static_cast<int32_t>(args.Exception()))).c_str());
            args.Handled(true);
        });
    }
    Markup::IXamlType GetXamlType(winrt::Windows::UI::Xaml::Interop::TypeName const& type) { return provider().GetXamlType(type); }
    Markup::IXamlType GetXamlType(hstring const& name) { return provider().GetXamlType(name); }
    com_array<Markup::XmlnsDefinition> GetXmlnsDefinitions() { return provider().GetXmlnsDefinitions(); }

private:
    XamlTypeInfo::XamlControlsXamlMetaDataProvider provider() {
        if (!m_provider) m_provider = XamlTypeInfo::XamlControlsXamlMetaDataProvider();
        return m_provider;
    }
    XamlTypeInfo::XamlControlsXamlMetaDataProvider m_provider{nullptr};
};

// ---- the document -------------------------------------------------------------------------------

hstring str(JsonObject const& o, std::wstring_view key) {
    auto v = o.TryLookup(key);
    return v && v.ValueType() == JsonValueType::String ? v.GetString() : hstring{};
}
bool flag(JsonObject const& o, std::wstring_view key) {
    auto v = o.TryLookup(key);
    return v && v.ValueType() == JsonValueType::Boolean && v.GetBoolean();
}
double num(JsonObject const& o, std::wstring_view key) {
    auto v = o.TryLookup(key);
    return v && v.ValueType() == JsonValueType::Number ? v.GetNumber() : 0.0;
}
JsonObject obj(JsonObject const& o, std::wstring_view key) {
    auto v = o.TryLookup(key);
    return v && v.ValueType() == JsonValueType::Object ? v.GetObject() : JsonObject{nullptr};
}
std::vector<JsonObject> arr(JsonObject const& o, std::wstring_view key) {
    std::vector<JsonObject> out;
    auto v = o.TryLookup(key);
    if (v && v.ValueType() == JsonValueType::Array)
        for (auto const& item : v.GetArray()) out.push_back(item.GetObject());
    return out;
}

// ---- pieces -------------------------------------------------------------------------------------

constexpr wchar_t PANE_XAML[] = LR"xaml(
<Grid xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
      Background="{ThemeResource ApplicationPageBackgroundThemeBrush}">
  <Grid.RowDefinitions><RowDefinition Height="*"/><RowDefinition Height="Auto"/></Grid.RowDefinitions>
  <Grid x:Name="Browse">
    <Grid.RowDefinitions><RowDefinition Height="Auto"/><RowDefinition Height="Auto"/><RowDefinition Height="Auto"/><RowDefinition Height="*"/></Grid.RowDefinitions>
    <AutoSuggestBox x:Name="Search" Margin="12,12,12,4" QueryIcon="Find" UpdateTextOnSelect="False" MaxSuggestionListHeight="480"/>
    <SelectorBar x:Name="Modes" Grid.Row="1" Margin="4,0"/>
    <Grid Grid.Row="2" Margin="16,8,12,4">
      <TextBlock x:Name="ListTitle" Style="{StaticResource BodyStrongTextBlockStyle}" VerticalAlignment="Center"/>
      <ComboBox x:Name="Sort" HorizontalAlignment="Right"/>
    </Grid>
    <ListView x:Name="List" Grid.Row="3" IsItemClickEnabled="True" SelectionMode="Single" Padding="4,0"/>
    <StackPanel x:Name="Status" Grid.Row="3" Margin="16" Spacing="12">
      <ProgressRing x:Name="Loading" Width="28" Height="28"/>
      <TextBlock x:Name="Message" TextWrapping="Wrap" Foreground="{ThemeResource TextFillColorSecondaryBrush}"/>
      <Button x:Name="Retry" Content="Try again"/>
    </StackPanel>
  </Grid>
  <Grid x:Name="Detail" Visibility="Collapsed">
    <Grid.RowDefinitions><RowDefinition Height="Auto"/><RowDefinition Height="Auto"/><RowDefinition Height="*"/></Grid.RowDefinitions>
    <Grid Margin="16,12,8,8">
      <StackPanel Margin="0,0,44,0">
        <TextBlock x:Name="Title" Style="{StaticResource SubtitleTextBlockStyle}" TextWrapping="Wrap"/>
        <TextBlock x:Name="Subtitle" Foreground="{ThemeResource TextFillColorSecondaryBrush}" TextWrapping="Wrap"/>
        <TextBlock x:Name="Badges" FontWeight="SemiBold" Foreground="{ThemeResource SystemFillColorCautionBrush}"/>
      </StackPanel>
      <Button x:Name="Close" HorizontalAlignment="Right" VerticalAlignment="Top" AutomationProperties.Name="Close" Style="{StaticResource DefaultButtonStyle}">
        <SymbolIcon Symbol="Cancel"/>
      </Button>
    </Grid>
    <StackPanel Grid.Row="1" Orientation="Horizontal" Spacing="8" Margin="16,0,12,8">
      <ToggleButton x:Name="Follow" Content="Follow"/>
      <Button x:Name="Reload" Content="Reload"/>
      <HyperlinkButton x:Name="Link"/>
    </StackPanel>
    <ScrollViewer Grid.Row="2"><StackPanel x:Name="Facts" Margin="16,0,16,16" Spacing="6"/></ScrollViewer>
  </Grid>
  <Grid x:Name="Options" Visibility="Collapsed">
    <Grid.RowDefinitions><RowDefinition Height="Auto"/><RowDefinition Height="*"/></Grid.RowDefinitions>
    <Grid Margin="16,12,8,8">
      <TextBlock Text="Map" Style="{StaticResource SubtitleTextBlockStyle}" VerticalAlignment="Center"/>
      <Button x:Name="OptionsClose" HorizontalAlignment="Right" AutomationProperties.Name="Close"><SymbolIcon Symbol="Cancel"/></Button>
    </Grid>
    <ScrollViewer Grid.Row="1"><StackPanel x:Name="Items" Margin="16,0,16,16" Spacing="8"/></ScrollViewer>
  </Grid>
  <TextBlock x:Name="Credits" Grid.Row="1" Margin="16,6,16,8" FontSize="10" TextWrapping="Wrap" Foreground="{ThemeResource TextFillColorSecondaryBrush}"/>
</Grid>)xaml";

constexpr wchar_t BUTTONS_XAML[] = LR"xaml(
<StackPanel xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
      Background="{ThemeResource ApplicationPageBackgroundThemeBrush}" Padding="4" Spacing="4">
  <Button x:Name="Layers" Width="40" Height="40" Padding="0" ToolTipService.ToolTip="Map layers and settings" AutomationProperties.Name="Map layers and settings"><FontIcon Glyph="&#xE81E;" FontSize="18"/></Button>
  <Button x:Name="Tilt" Width="40" Height="40" Padding="0" Content="3D" FontWeight="SemiBold" ToolTipService.ToolTip="Tilt (T)" AutomationProperties.Name="Tilt"/>
  <Button x:Name="North" Width="40" Height="40" Padding="0" ToolTipService.ToolTip="Reset to north up (N)" AutomationProperties.Name="Reset to north up">
    <FontIcon Glyph="&#xE74A;" FontSize="18" RenderTransformOrigin="0.5,0.5"><FontIcon.RenderTransform><RotateTransform x:Name="Turn"/></FontIcon.RenderTransform></FontIcon>
  </Button>
  <Button x:Name="In" Width="40" Height="40" Padding="0" ToolTipService.ToolTip="Zoom in (+)" AutomationProperties.Name="Zoom in"><SymbolIcon Symbol="Add"/></Button>
  <Button x:Name="Out" Width="40" Height="40" Padding="0" ToolTipService.ToolTip="Zoom out (-)" AutomationProperties.Name="Zoom out"><SymbolIcon Symbol="Remove"/></Button>
  <Button x:Name="Help" Width="40" Height="40" Padding="0" ToolTipService.ToolTip="Keyboard shortcuts (?)" AutomationProperties.Name="Keyboard shortcuts"><SymbolIcon Symbol="Help"/></Button>
</StackPanel>)xaml";

/// One row of the lists: two lines at the left, a value and a badge at the right.
constexpr wchar_t ROW_XAML[] = LR"xaml(
<Grid xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml" Padding="0,6" ColumnSpacing="8">
  <Grid.ColumnDefinitions><ColumnDefinition Width="*"/><ColumnDefinition Width="Auto"/></Grid.ColumnDefinitions>
  <StackPanel>
    <TextBlock x:Name="A" FontWeight="SemiBold" TextTrimming="CharacterEllipsis"/>
    <TextBlock x:Name="B" Foreground="{ThemeResource TextFillColorSecondaryBrush}" Style="{StaticResource CaptionTextBlockStyle}" TextWrapping="Wrap"/>
  </StackPanel>
  <StackPanel Grid.Column="1">
    <TextBlock x:Name="C" HorizontalAlignment="Right" TextAlignment="Right" TextWrapping="Wrap" MaxWidth="200" Foreground="{ThemeResource TextFillColorSecondaryBrush}"/>
    <TextBlock x:Name="D" HorizontalAlignment="Right" TextAlignment="Right" TextWrapping="Wrap" MaxWidth="140" Style="{StaticResource CaptionTextBlockStyle}"/>
  </StackPanel>
</Grid>)xaml";

template <class T>
T find(FrameworkElement const& root, std::wstring_view name) {
    return root.FindName(name).as<T>();
}

void put(TextBlock const& block, hstring const& text) {
    if (block.Text() != text) block.Text(text);
    auto shown = text.empty() ? Visibility::Collapsed : Visibility::Visible;
    if (block.Visibility() != shown) block.Visibility(shown);
}

struct Row {
    FrameworkElement root{nullptr};
    TextBlock a{nullptr}, b{nullptr}, c{nullptr}, d{nullptr};

    Row() {
        root = Markup::XamlReader::Load(ROW_XAML).as<FrameworkElement>();
        a = find<TextBlock>(root, L"A");
        b = find<TextBlock>(root, L"B");
        c = find<TextBlock>(root, L"C");
        d = find<TextBlock>(root, L"D");
    }
    void set(hstring const& title, hstring const& sub, hstring const& value, hstring const& extra) {
        put(a, title);
        put(b, sub);
        put(c, value);
        put(d, extra);
    }
};

/// A tone's colour, from the system's theme.
void paint(TextBlock const& block, hstring const& tone) {
    auto name = tone == L"good" ? L"SystemFillColorSuccessBrush" : tone == L"warn" ? L"SystemFillColorCautionBrush" : tone == L"bad" ? L"SystemFillColorCriticalBrush" : L"TextFillColorSecondaryBrush";
    if (auto brush = Application::Current().Resources().TryLookup(box_value(name))) block.Foreground(brush.as<Media::Brush>());
}

/// Puts the picture at `url` into `image`. Asked for here because the photos' hosts refuse XAML's
/// own request, which does not say who asks (crates/backend/src/images.rs).
fire_and_forget load(Image image, hstring url) {
    std::string type;
    try {
        Media::Imaging::BitmapImage source;
        image.Source(source);
        winrt::Windows::Web::Http::HttpClient client;
        client.DefaultRequestHeaders().TryAppendWithoutValidation(L"User-Agent", L"RustRadar (+https://github.com/felixgoff/RustRadar)");
        auto answer = co_await client.GetAsync(winrt::Windows::Foundation::Uri(url));
        answer.EnsureSuccessStatusCode();
        if (auto media = answer.Content().Headers().ContentType()) type = to_string(media.MediaType());
        auto bytes = co_await answer.Content().ReadAsBufferAsync();
        winrt::Windows::Storage::Streams::InMemoryRandomAccessStream stream;
        co_await stream.WriteAsync(bytes);
        stream.Seek(0);
        winrt::Windows::Foundation::IAsyncAction shown;
        {
            Context context;  // not the caller's any more
            shown = source.SetSourceAsync(stream);
        }
        co_await shown;
        co_return;
    } catch (hresult_error const& e) {
        log(("photo (" + type + "): " + to_string(e.message())).c_str());
    } catch (...) {
        log("photo: failed");
    }
    try {
        image.Visibility(Visibility::Collapsed);  // no gap where it would be
    } catch (...) {
    }
}

TextBlock heading(hstring const& text) {
    TextBlock block;
    block.Text(text);
    block.FontWeight({600});
    block.Margin({0, 12, 0, 0});
    return block;
}

// ---- the interface ------------------------------------------------------------------------------

struct Host {
    HWND window{};
    Send to_rust{};
    winrt::Microsoft::UI::Dispatching::DispatcherQueueController queue{nullptr};
    Application app{nullptr};
    Hosting::WindowsXamlManager xaml{nullptr};
    DesktopWindowXamlSource pane_source{nullptr}, buttons_source{nullptr};
    FrameworkElement pane{nullptr}, buttons{nullptr};

    bool busy = false;  // controls are being set from the document: their events are not the user's
    bool options = false;
    std::vector<hstring> list_ids, result_ids, sort_ids, mode_ids;
    std::vector<Row> rows;
    std::wstring results_shape, sort_shape, facts_shape, items_shape;
    std::vector<Row> facts;
    std::vector<std::function<void(JsonObject const&)>> item_updates;
    JsonObject last{nullptr};

    // -- commands

    void send(std::wstring_view what, hstring const& id = {}, std::wstring_view key = {}, JsonValue const& value = nullptr) {
        JsonObject command;
        command.Insert(L"do", JsonValue::CreateStringValue(what));
        if (!id.empty()) command.Insert(L"id", JsonValue::CreateStringValue(id));
        if (value) command.Insert(key, value);
        to_rust(to_string(command.Stringify()).c_str());
    }

    void on_click(FrameworkElement const& root, std::wstring_view name, std::function<void()> then) {
        find<Primitives::ButtonBase>(root, name).Click([then](auto&&, auto&&) { then(); });
    }

    // -- start

    void start() {
        queue = winrt::Microsoft::UI::Dispatching::DispatcherQueueController::CreateOnCurrentThread();
        app = make<App>();
        xaml = Hosting::WindowsXamlManager::InitializeForCurrentThread();
        app.Resources().MergedDictionaries().Append(XamlControlsResources());

        pane = Markup::XamlReader::Load(PANE_XAML).as<FrameworkElement>();
        buttons = Markup::XamlReader::Load(BUTTONS_XAML).as<FrameworkElement>();
        auto id = winrt::Microsoft::UI::GetWindowIdFromWindow(window);
        for (auto [source, content] : {std::pair{&pane_source, &pane}, std::pair{&buttons_source, &buttons}}) {
            *source = DesktopWindowXamlSource();
            source->Initialize(id);
            source->Content(content->as<UIElement>());
        }
        wire();
        layout();
        check_bool(SetWindowSubclass(window, &Host::window_proc, 1, reinterpret_cast<DWORD_PTR>(this)));
    }

    void wire() {
        auto search = find<AutoSuggestBox>(pane, L"Search");
        search.TextChanged([this](AutoSuggestBox const& box, AutoSuggestBoxTextChangedEventArgs const& args) {
            if (args.Reason() != AutoSuggestionBoxTextChangeReason::UserInput) return;
            if (box.Text().empty()) send(L"clearSearch");
            else send(L"search", {}, L"text", JsonValue::CreateStringValue(box.Text()));
        });
        search.QuerySubmitted([this](AutoSuggestBox const& box, AutoSuggestBoxQuerySubmittedEventArgs const& args) {
            uint32_t at = 0;
            if (auto chosen = args.ChosenSuggestion(); chosen && box.ItemsSource()) {
                if (!box.ItemsSource().as<winrt::Windows::Foundation::Collections::IVector<IInspectable>>().IndexOf(chosen, at)) return;
            }
            if (at >= result_ids.size()) return;
            auto id = result_ids[at];
            box.Text(L"");
            box.IsSuggestionListOpen(false);
            send(L"result", id);
        });
        find<SelectorBar>(pane, L"Modes").SelectionChanged([this](SelectorBar const& bar, auto&&) {
            uint32_t at = 0;
            if (!busy && bar.SelectedItem() && bar.Items().IndexOf(bar.SelectedItem(), at) && at < mode_ids.size()) send(L"mode", mode_ids[at]);
        });
        find<ComboBox>(pane, L"Sort").SelectionChanged([this](IInspectable const& sender, auto&&) {
            auto at = sender.as<ComboBox>().SelectedIndex();
            if (!busy && at >= 0 && at < static_cast<int>(sort_ids.size())) send(L"sort", sort_ids[at]);
        });
        auto list = find<ListView>(pane, L"List");
        list.ItemClick([this, list](auto&&, ItemClickEventArgs const& args) {
            uint32_t at = 0;
            if (list.Items().IndexOf(args.ClickedItem(), at) && at < list_ids.size()) send(L"pick", list_ids[at]);
        });
        on_click(pane, L"Retry", [this] { send(last && !str(last, L"error").empty() ? L"retryFeed" : L"retry"); });
        on_click(pane, L"Close", [this] { send(L"close"); });
        on_click(pane, L"Follow", [this] { send(L"follow"); });
        on_click(pane, L"Reload", [this] { send(L"reload"); });
        on_click(pane, L"OptionsClose", [this] { show_options(false); });
        on_click(buttons, L"Layers", [this] { show_options(!options); });
        on_click(buttons, L"Tilt", [this] { send(L"tilt"); });
        on_click(buttons, L"North", [this] { send(L"north"); });
        on_click(buttons, L"In", [this] { send(L"zoom", {}, L"value", JsonValue::CreateNumberValue(1)); });
        on_click(buttons, L"Out", [this] { send(L"zoom", {}, L"value", JsonValue::CreateNumberValue(-1)); });
        on_click(buttons, L"Help", [this] { send(L"help"); });
    }

    void show_options(bool on) {
        Context context;  // a button's click, not Rust's call
        options = on;
        if (last) show(last);
    }

    // -- where things are

    void layout() {
        RECT r{};
        GetClientRect(window, &r);
        auto scale = GetDpiForWindow(window) / 96.0;
        auto px = [scale](int v) { return static_cast<int32_t>(v * scale + 0.5); };
        if (r.right <= 0 || r.bottom <= 0) return;
        pane_source.SiteBridge().MoveAndResize({0, 0, px(PANE), r.bottom});
        buttons_source.SiteBridge().MoveAndResize({r.right - px(BUTTONS + 16), r.bottom - px(BUTTONS_H + 28), px(BUTTONS), px(BUTTONS_H)});
    }

    static LRESULT CALLBACK window_proc(HWND window, UINT message, WPARAM w, LPARAM l, UINT_PTR, DWORD_PTR self) {
        auto result = DefSubclassProc(window, message, w, l);
        try {
            if (message == WM_SIZE || message == WM_DPICHANGED) reinterpret_cast<Host*>(self)->layout();
            // a click on the map takes the keyboard back from the islands
            if (message == WM_LBUTTONDOWN && GetFocus() != window) SetFocus(window);
        } catch (...) {
        }
        return result;
    }

    // -- the document on screen

    void show(JsonObject const& doc) {
        last = doc;
        busy = true;
        // a dialog Rust draws over the map: nothing in its way
        auto dialog = flag(doc, L"dialog");
        for (auto const& source : {pane_source, buttons_source}) dialog ? source.SiteBridge().Hide() : source.SiteBridge().Show();
        auto detail = obj(doc, L"detail");
        auto visible = [](bool on) { return on ? Visibility::Visible : Visibility::Collapsed; };
        find<Grid>(pane, L"Options").Visibility(visible(options));
        find<Grid>(pane, L"Detail").Visibility(visible(!options && detail));
        find<Grid>(pane, L"Browse").Visibility(visible(!options && !detail));
        put(find<TextBlock>(pane, L"Credits"), str(doc, L"credits"));
        find<Button>(buttons, L"Tilt").Content(box_value(flag(doc, L"tilted") ? L"2D" : L"3D"));
        find<Media::RotateTransform>(buttons, L"Turn").Angle(-num(doc, L"bearing"));
        if (options) show_items(doc);
        else if (detail) show_detail(detail);
        else show_browse(doc);
        busy = false;
        #ifdef DEBUG
        rehearse(doc);
        #endif
    }

    void show_browse(JsonObject const& doc) {
        auto modes = find<SelectorBar>(pane, L"Modes");
        auto all = arr(doc, L"modes");
        if (mode_ids.size() != all.size()) {
            modes.Items().Clear();
            mode_ids.clear();
            for (auto const& mode : all) {
                SelectorBarItem item;
                item.Text(str(mode, L"title"));
                modes.Items().Append(item);
                mode_ids.push_back(str(mode, L"id"));
            }
        }
        for (uint32_t i = 0; i < mode_ids.size(); ++i)
            if (mode_ids[i] == str(doc, L"mode") && modes.SelectedItem() != modes.Items().GetAt(i)) modes.SelectedItem(modes.Items().GetAt(i));

        auto searched = obj(doc, L"search");
        auto search = find<AutoSuggestBox>(pane, L"Search");
        search.PlaceholderText(str(searched, L"placeholder"));
        auto focused = search.FocusState() != FocusState::Unfocused;
        if (!focused && search.Text() != str(searched, L"query")) search.Text(str(searched, L"query"));
        auto results = arr(searched, L"results");
        std::wstring shape;
        for (auto const& r : results) shape += str(r, L"id") + L"\n" + str(r, L"subtitle") + L"\n";
        if (shape != results_shape) {
            results_shape = shape;
            result_ids.clear();
            auto items = single_threaded_observable_vector<IInspectable>();
            for (auto const& r : results) {
                Row row;
                row.set(str(r, L"title"), str(r, L"subtitle"), {}, {});
                AutomationProperties::SetName(row.root, str(r, L"title") + L", " + str(r, L"subtitle"));
                items.Append(row.root);
                result_ids.push_back(str(r, L"id"));
            }
            search.ItemsSource(items);
            search.IsSuggestionListOpen(!results.empty());
        }

        auto listed = obj(doc, L"list");
        auto phase = str(listed, L"phase");
        auto title = str(listed, L"title");
        if (phase == L"rows") title = title + L"  " + to_hstring(static_cast<int>(num(listed, L"total")));
        put(find<TextBlock>(pane, L"ListTitle"), title);
        show_sort(obj(listed, L"sort"));

        auto list = find<ListView>(pane, L"List");
        auto items = arr(listed, L"rows");
        while (rows.size() > items.size()) {
            list.Items().RemoveAtEnd();
            rows.pop_back();
        }
        list_ids.clear();
        int selected = -1;
        for (size_t i = 0; i < items.size(); ++i) {
            auto const& item = items[i];
            if (i == rows.size()) {
                rows.emplace_back();
                list.Items().Append(rows[i].root);
            }
            auto badge = obj(item, L"badge");
            rows[i].set(str(item, L"title"), str(item, L"subtitle"), str(item, L"value"), badge ? str(badge, L"text") : hstring{});
            if (badge) paint(rows[i].d, str(badge, L"tone"));
            AutomationProperties::SetName(rows[i].root, str(item, L"title") + L", " + str(item, L"subtitle") + L", " + str(item, L"value"));
            list_ids.push_back(str(item, L"id"));
            if (flag(item, L"selected")) selected = static_cast<int>(i);
        }
        if (list.SelectedIndex() != selected) list.SelectedIndex(selected);

        auto error = str(doc, L"error");
        auto loading = phase == L"loading" && error.empty();
        find<StackPanel>(pane, L"Status").Visibility(phase == L"rows" ? Visibility::Collapsed : Visibility::Visible);
        auto ring = find<ProgressRing>(pane, L"Loading");
        ring.IsActive(loading);
        ring.Visibility(loading ? Visibility::Visible : Visibility::Collapsed);
        put(find<TextBlock>(pane, L"Message"), error.empty() ? str(listed, L"message") : error);
        find<Button>(pane, L"Retry").Visibility(!error.empty() || (phase == L"failed" && flag(listed, L"canRetry")) ? Visibility::Visible : Visibility::Collapsed);
    }

    void show_sort(JsonObject const& sort) {
        auto box = find<ComboBox>(pane, L"Sort");
        box.Visibility(sort ? Visibility::Visible : Visibility::Collapsed);
        if (sort) fill(box, sort, sort_shape, sort_ids);
    }

    /// Puts a choice's options and value into a drop-down.
    static void fill(ComboBox const& box, JsonObject const& choice, std::wstring& shape, std::vector<hstring>& ids) {
        std::wstring now;
        auto options = arr(choice, L"options");
        for (auto const& o : options) now += str(o, L"id") + L"\n";
        if (now != shape) {
            shape = now;
            ids.clear();
            box.Items().Clear();
            for (auto const& o : options) {
                box.Items().Append(box_value(str(o, L"title")));
                ids.push_back(str(o, L"id"));
            }
        }
        AutomationProperties::SetName(box, str(choice, L"title"));
        for (size_t i = 0; i < ids.size(); ++i)
            if (ids[i] == str(choice, L"value") && box.SelectedIndex() != static_cast<int>(i)) box.SelectedIndex(static_cast<int>(i));
    }

    // -- details

    /// A line of the details: what it says, and the command a click on it sends.
    struct Fact {
        hstring label, note, value, extra, tone, command, id;
        bool dim = false;
    };

    void show_detail(JsonObject const& detail) {
        put(find<TextBlock>(pane, L"Title"), str(detail, L"title"));
        put(find<TextBlock>(pane, L"Subtitle"), str(detail, L"subtitle"));
        hstring badges;
        for (auto const& badge : arr(detail, L"badges")) badges = badges + (badges.empty() ? L"" : L" · ") + str(badge, L"text");
        put(find<TextBlock>(pane, L"Badges"), badges);
        auto follow = find<Primitives::ToggleButton>(pane, L"Follow");
        follow.Visibility(detail.HasKey(L"following") ? Visibility::Visible : Visibility::Collapsed);
        follow.IsChecked(flag(detail, L"following"));
        auto reload = find<Button>(pane, L"Reload");
        reload.Visibility(flag(detail, L"canReload") ? Visibility::Visible : Visibility::Collapsed);
        reload.IsEnabled(!flag(detail, L"reloading"));
        auto link = find<HyperlinkButton>(pane, L"Link");
        auto to = obj(detail, L"link");
        link.Visibility(to ? Visibility::Visible : Visibility::Collapsed);
        if (to) {
            link.Content(box_value(str(to, L"title")));
            link.NavigateUri(winrt::Windows::Foundation::Uri(str(to, L"url")));
        }

        // what is shown, section by section; the controls are made again only when its shape changes
        std::vector<std::pair<hstring, std::vector<Fact>>> sections;
        std::vector<Fact> route;
        for (auto end : {L"origin", L"destination"})
            if (auto o = obj(detail, end); o && !str(o, L"code").empty()) {
                auto time = str(o, L"time");
                route.push_back({str(o, L"code"), str(o, L"city"), time.empty() ? hstring{} : str(o, L"label") + L" " + time, str(o, L"note"), str(o, L"tone"), hstring(end), {}});
            }
        auto progress = obj(detail, L"progress");
        if (!route.empty()) sections.push_back({L"Route", route});
        for (auto const& section : arr(detail, L"sections")) {
            std::vector<Fact> lines;
            for (auto const& r : arr(section, L"rows")) lines.push_back({str(r, L"label"), str(r, L"note"), str(r, L"value"), {}, str(r, L"tone"), {}, {}, flag(r, L"dim")});
            if (!lines.empty()) sections.push_back({str(section, L"title"), lines});
        }
        auto board = obj(detail, L"board");
        if (board) {
            std::vector<Fact> lines;
            for (auto const& r : arr(board, L"rows")) {
                auto on = flag(r, L"enabled");
                auto note = str(r, L"subtitle") + (str(r, L"note").empty() ? hstring{} : L"\n" + str(r, L"note"));
                lines.push_back({str(r, L"time") + L"  " + str(r, L"title"), note, str(r, L"day"), str(r, L"status"), str(r, L"tone"), on ? L"boardPick" : L"", str(r, L"id")});
            }
            auto phase = str(board, L"phase");
            if (phase == L"loading") lines.push_back({L"Loading…"});
            if (phase == L"empty") lines.push_back({L"No flights listed."});
            if (phase == L"failed") lines.push_back({L"Couldn't load the board. Try again", {}, {}, {}, {}, L"boardRetry"});
            if (flag(board, L"more")) lines.push_back({flag(board, L"busy") ? L"Loading…" : L"Show more", {}, {}, {}, {}, L"boardMore"});
            sections.push_back({str(board, L"mode") == L"arrivals" ? L"Arrivals" : L"Departures", lines});
        }

        auto photo = str(detail, L"photo");
        std::wstring shape = std::wstring(str(detail, L"kind") + str(detail, L"id") + photo + (progress ? L"p" : L""));
        for (auto const& [title, lines] : sections) {
            shape += L"\n#" + title;
            for (auto const& line : lines) shape += L"\n" + line.command + L"|" + line.id;
        }
        auto into = find<StackPanel>(pane, L"Facts");
        if (shape != facts_shape) {
            facts_shape = shape;
            facts.clear();
            into.Children().Clear();
            if (!photo.empty()) {
                Image image;
                load(image, photo);
                image.Stretch(Media::Stretch::UniformToFill);
                image.Height(180);
                AutomationProperties::SetName(image, L"Photo of " + str(detail, L"title"));
                into.Children().Append(image);
                TextBlock credit;
                credit.Text(str(detail, L"photoCredit"));
                credit.FontSize(12);
                paint(credit, {});
                into.Children().Append(credit);
            }
            if (board) {
                RadioButtons which;
                which.MaxColumns(2);
                which.Items().Append(box_value(L"Departures"));
                which.Items().Append(box_value(L"Arrivals"));
                which.SelectedIndex(str(board, L"mode") == L"arrivals" ? 1 : 0);
                which.SelectionChanged([this](IInspectable const& sender, auto&&) {
                    auto at = sender.as<RadioButtons>().SelectedIndex();
                    if (!busy && at >= 0) send(L"boardMode", at == 1 ? L"arrivals" : L"departures");
                });
                into.Children().Append(which);
            }
            for (auto const& [title, lines] : sections) {
                into.Children().Append(heading(title));
                for (auto const& line : lines) {
                    Row row;
                    if (line.command.empty()) {
                        into.Children().Append(row.root);
                    } else {
                        Button button;
                        button.Content(row.root);
                        button.HorizontalAlignment(HorizontalAlignment::Stretch);
                        button.HorizontalContentAlignment(HorizontalAlignment::Stretch);
                        button.Click([this, command = line.command, id = line.id](auto&&, auto&&) { send(command, id); });
                        into.Children().Append(button);
                    }
                    facts.push_back(row);
                }
                if (progress && title == L"Route") {
                    ProgressBar bar;
                    bar.Name(L"Progress");
                    bar.Maximum(1);
                    into.Children().Append(bar);
                    facts.emplace_back();
                    into.Children().Append(facts.back().root);
                }
            }
        }
        size_t at = 0;
        for (auto const& [title, lines] : sections) {
            for (auto const& line : lines) {
                auto& row = facts[at++];
                row.set(line.label, line.note, line.value, line.extra);
                paint(line.extra.empty() ? row.c : row.d, line.tone);
                row.root.Opacity(line.dim ? 0.55 : 1.0);
                AutomationProperties::SetName(row.root, line.label + L" " + line.value + L" " + line.extra);
            }
            if (progress && title == L"Route") {
                facts[at++].set({}, str(progress, L"text"), {}, {});
                for (auto const& child : into.Children())
                    if (auto bar = child.try_as<ProgressBar>()) bar.Value(num(progress, L"value"));
            }
        }
    }

    // -- layers and settings

    void show_items(JsonObject const& doc) {
        auto groups = arr(doc, L"settings");
        std::wstring shape{str(doc, L"mode")};
        std::vector<JsonObject> values;  // each control's part of the document, in their order
        for (auto const& mode : arr(doc, L"modes"))
            if (str(mode, L"id") != str(doc, L"mode")) values.push_back(mode);
        for (auto const& group : groups)
            for (auto const& item : arr(group, L"items")) values.push_back(item);
        for (auto const& value : values) shape += L"\n" + str(value, L"id");
        if (shape != items_shape) {
            items_shape = shape;
            item_updates.clear();
            auto into = find<StackPanel>(pane, L"Items");
            into.Children().Clear();
            into.Children().Append(heading(L"Also show"));
            for (auto const& mode : arr(doc, L"modes"))
                if (str(mode, L"id") != str(doc, L"mode")) into.Children().Append(toggle(mode, L"alsoShow", L"shown"));
            for (auto const& group : groups) {
                into.Children().Append(heading(str(group, L"title")));
                for (auto const& item : arr(group, L"items")) {
                    auto kind = str(item, L"kind");
                    into.Children().Append(kind == L"toggle" ? toggle(item, L"set", L"on") : kind == L"choice" ? choice(item) : slider(item));
                }
            }
            Button keys;
            keys.Content(box_value(L"API keys and Flightradar24 login"));
            keys.Margin({0, 12, 0, 0});
            keys.Click([this](auto&&, auto&&) { send(L"keys"); });
            into.Children().Append(keys);
        }
        for (size_t i = 0; i < values.size() && i < item_updates.size(); ++i) item_updates[i](values[i]);
    }

    static StackPanel labelled(JsonObject const& item) {
        StackPanel panel;
        TextBlock title;
        title.Text(str(item, L"title"));
        title.TextWrapping(TextWrapping::Wrap);
        panel.Children().Append(title);
        if (auto hint = str(item, L"hint"); !hint.empty()) {
            TextBlock note;
            note.Text(hint);
            note.FontSize(12);
            note.TextWrapping(TextWrapping::Wrap);
            paint(note, {});
            panel.Children().Append(note);
        }
        return panel;
    }

    UIElement toggle(JsonObject const& item, hstring const& command, hstring const& key) {
        Grid grid;
        auto label = labelled(item);
        label.Margin({0, 0, 60, 0});
        label.VerticalAlignment(VerticalAlignment::Center);
        ToggleSwitch box;
        box.OnContent(nullptr);
        box.OffContent(nullptr);
        box.MinWidth(0);
        box.HorizontalAlignment(HorizontalAlignment::Right);
        AutomationProperties::SetName(box, str(item, L"title"));
        box.Toggled([this, command, id = str(item, L"id")](IInspectable const& sender, auto&&) {
            if (!busy) send(command, id, L"on", JsonValue::CreateBooleanValue(sender.as<ToggleSwitch>().IsOn()));
        });
        grid.Children().Append(label);
        grid.Children().Append(box);
        item_updates.push_back([box, key](JsonObject const& now) {
            if (box.IsOn() != flag(now, key)) box.IsOn(flag(now, key));
        });
        return grid;
    }

    UIElement choice(JsonObject const& item) {
        auto panel = labelled(item);
        ComboBox box;
        box.HorizontalAlignment(HorizontalAlignment::Stretch);
        auto shape = std::make_shared<std::wstring>();
        auto ids = std::make_shared<std::vector<hstring>>();
        box.SelectionChanged([this, ids, id = str(item, L"id")](IInspectable const& sender, auto&&) {
            auto at = sender.as<ComboBox>().SelectedIndex();
            if (!busy && at >= 0 && at < static_cast<int>(ids->size())) send(L"set", id, L"value", JsonValue::CreateStringValue((*ids)[at]));
        });
        panel.Children().Append(box);
        item_updates.push_back([box, shape, ids](JsonObject const& now) { fill(box, now, *shape, *ids); });
        return panel;
    }

    UIElement slider(JsonObject const& item) {
        auto panel = labelled(item);
        Slider bar;
        bar.Minimum(num(item, L"min"));
        bar.Maximum(num(item, L"max"));
        AutomationProperties::SetName(bar, str(item, L"title"));
        bar.ValueChanged([this, id = str(item, L"id")](auto&&, Primitives::RangeBaseValueChangedEventArgs const& args) {
            if (!busy) send(L"set", id, L"value", JsonValue::CreateNumberValue(args.NewValue()));
        });
        panel.Children().Append(bar);
        item_updates.push_back([bar](JsonObject const& now) {
            if (bar.Value() != num(now, L"number")) bar.Value(num(now, L"number"));
        });
        return panel;
    }

    #ifdef DEBUG
    /// Opens what RUSTRADAR_SHOW names, for the pictures CI takes (as platform/apple/Model.swift).
    bool rehearsed = false;
    void rehearse(JsonObject const& doc) {
        wchar_t text[64]{};
        if (rehearsed || !GetEnvironmentVariableW(L"RUSTRADAR_SHOW", text, 64)) return;
        std::wstring show{text};
        auto dash = show.find(L'-');
        auto mode = show.substr(0, dash), then = dash == std::wstring::npos ? L"" : show.substr(dash + 1);
        if (str(doc, L"mode") != mode) return send(L"mode", hstring(mode));
        if (then == L"detail") {
            auto listed = arr(obj(doc, L"list"), L"rows");
            if (listed.empty()) return;
            send(L"pick", str(listed[listed.size() > 1 ? 1 : 0], L"id"));
        }
        rehearsed = true;
        if (then == L"settings") show_options(true);
    }
    #endif
};

Host* g_host = nullptr;  // for the life of the process, as XAML's own thread state is

template <class F>
bool guarded(F&& run) {
    try {
        run();
        return true;
    } catch (hresult_error const& e) {
        log((to_string(e.message()) + " " + std::to_string(static_cast<int32_t>(e.code()))).c_str());
    } catch (std::exception const& e) {
        log(e.what());
    } catch (...) {
        log("failed");
    }
    return false;
}

}  // namespace

extern "C" __declspec(dllexport) bool rustradar_native_attach(void* window, Send send) {
    return guarded([&] {
        wchar_t path[MAX_PATH]{};
        HMODULE self{};
        check_bool(GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, reinterpret_cast<LPCWSTR>(&rustradar_native_attach), &self));
        check_bool(GetModuleFileNameW(self, path, MAX_PATH));
        g_folder = std::wstring(path).substr(0, std::wstring(path).find_last_of(L'\\'));
        // WinUI loads its parts by name
        SetDllDirectoryW(g_folder.c_str());
        Context context;
        auto host = new Host;
        host->window = static_cast<HWND>(window);
        host->to_rust = send;
        host->start();
        g_host = host;
    });
}

extern "C" __declspec(dllexport) void rustradar_native_update(const char* json) {
    if (!g_host) return;
    guarded([&] {
        Context context;
        g_host->show(JsonObject::Parse(to_hstring(json)));
    });
    g_host->busy = false;
}

/// A message before the window gets it: Tab, the arrows and shortcuts inside the islands.
extern "C" __declspec(dllexport) bool rustradar_native_message(const MSG* message) {
    return g_host && ContentPreTranslateMessage(message);
}
