//! Icons beyond GPUI Kit's default set, embedded on top of its `Assets`.

use std::borrow::Cow;

use gentle_core::provider_brand::Brand;

use gpui_kit::{AssetSource, Result, SharedString};

gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [
        Activity,
        CodeXml,
        FilePen,
        Save,
        Wrench,
        Shield,
        Sparkles,
        Flame,
        MessageSquare,
        Braces,
        FileCode,
        FileDiff,
        Files,
        Image,
        Lock,
        Package,
        Funnel,
        OctagonX,
        Columns2,
        Rows2,
        GripHorizontal,
        Pencil,
        Bot,
        Brain,
        Command,
        Gauge,
        GitBranch,
        KeyRound,
        Layers,
        ListTodo,
        LogIn,
        LogOut,
        RefreshCw,
        RotateCcwClock,
        Settings,
        ShieldCheck,
        SquareTerminal,
        Trash,
        Unlink,
        Upload,
        Users,
        X,
        Zap,
        Paperclip,
        // Configuration → Agent UI.
        Shapes,
        // Configuration → Water reminder.
        Droplets,
        // Configuration → Keyboard.
        Keyboard,
        // Architecture docs and the diagram renderer.
        BookOpen,
        FileText,
        NotebookPen,
        Workflow,
        Download,
        // File tree header and context menu.
        FilePlus,
        FolderPlus,
        FolderInput,
        ArrowUpRight,
        Terminal,
        CopyPlus,
        Scissors,
        ClipboardPaste,
        ChevronsDownUp,
        Diff,
        // Changes and Branches tabs.
        List,
        ListTree,
        Archive,
        Tag,
        Cloud,
        FolderGit,
        GitCommitHorizontal,
        // The Git pane: graph, pull, push, new branch, jump to HEAD, cherry-pick.
        GitGraph,
        ArrowDownToLine,
        ArrowUpFromLine,
        GitBranchPlus,
        LocateFixed,
        Cherry,
        // Profiles: routing models to agents.
        Route,
        // Effort levels (off, minimal, low; Lightbulb, Atom, Zap and Flame
        // are registered elsewhere).
        Moon,
        Feather,
        Leaf,
        // In-app browser panel.
        Maximize2,
        Minimize2,
        // Device cards and the instance tray.
        Smartphone,
        MonitorSmartphone,
        Power,
        // The music player.
        Music,
        SkipForward,
        Volume2,
        // Composer voice dictation: the recording stop glyph.
        CircleStop,
        Square,
        // The device panel.
        Apple,
        PanelRight,
        PictureInPicture2,
        // Configuration → Theme: share a theme, import one from a link.
        Share2,
        Link,
        // Generative UI diagrams: node kinds and the toolbar.
        Server,
        Database,
        Monitor,
        SquareFunction,
        StickyNote,
        ZoomIn,
        ZoomOut,
        Scan,
        Send,
        // Generative UI diagrams: groups, box selection and the lock.
        Group,
        Ungroup,
        SquareDashed,
        LockOpen,
        // Generative UI panels: tables, forms, checklists, kanban, charts.
        Table,
        ClipboardList,
        ListChecks,
        CheckCheck,
        SquareKanban,
        ChartColumn,
        GripVertical,
        Circle,
        ListIndentIncrease,
        ListIndentDecrease,
        ArrowUpDown,
        // Generative UI canvas kinds: sequence, state machine, timeline.
        ArrowLeftRight,
        CircleDot,
        ChartGantt,
        Flag,
        // The session's spend beside the send.
        DollarSign,
        // A diff pane's wrap toggle.
        TextWrap,
        // Pinned tabs and pinned generative UI surfaces.
        Pin,
        PinOff,
        // Canvas tabs: tools and the style panel.
        MousePointer2,
        Lasso,
        Hand,
        Pen,
        Highlighter,
        Eraser,
        WandSparkles,
        MoveUpRight,
        Slash,
        Type,
        PenTool,
        Signature,
        Spline,
        Hash,
        // Workspace badges (`workspaces::BadgeIcon`).
        Rocket,
        Gem,
        Crown,
        Coffee,
        Gamepad2,
        FlaskConical,
        Atom,
        Bug,
        Puzzle,
        Cat,
        // Configuration → Dictation: section headers and the engine's state.
        AudioLines,
        Languages,
        Speech,
        HardDriveDownload,
        CirclePower,
        // Configuration → Dictation → Bubble.
        MessageCircle,
        // The microphone's take ended without text (`dictation::bubble`).
        MicOff
    ]
);

// The icons a diagram element may name (`gentle_core::genui::style::ICONS`,
// kept in step: `genui::look::icon` finds them by path).
gpui_kit::assets::icon_assets!(
    DiagramIcons,
    [
        Activity,
        Archive,
        BookOpen,
        Bot,
        Box,
        Boxes,
        Brain,
        Bug,
        Building,
        Cable,
        Calendar,
        ChartColumn,
        CircleCheck,
        CircleX,
        Clock,
        Cloud,
        CloudCog,
        CloudDownload,
        CloudUpload,
        Code,
        Container,
        Cookie,
        Cpu,
        CreditCard,
        Database,
        DatabaseZap,
        Download,
        Eye,
        File,
        FileText,
        FingerprintPattern,
        Flag,
        Folder,
        Gauge,
        GitBranch,
        GitMerge,
        GitPullRequest,
        Globe,
        GraduationCap,
        Hammer,
        HardDrive,
        Heart,
        Hourglass,
        Image,
        Inbox,
        KeyRound,
        Laptop,
        Layers,
        Lightbulb,
        ListTodo,
        Lock,
        LogIn,
        LogOut,
        Mail,
        MapPin,
        MemoryStick,
        Merge,
        MessageSquare,
        Monitor,
        Network,
        Package,
        Pause,
        Play,
        Plug,
        Puzzle,
        Radio,
        Receipt,
        RefreshCw,
        Repeat,
        Rocket,
        Router,
        Satellite,
        Scale,
        ScanFace,
        Search,
        Send,
        Server,
        ServerCog,
        Settings,
        Shield,
        ShieldCheck,
        ShoppingCart,
        Smartphone,
        Sparkles,
        Split,
        SquareFunction,
        Star,
        Store,
        Table,
        Terminal,
        Timer,
        Trash,
        TriangleAlert,
        Truck,
        Unplug,
        Upload,
        User,
        Users,
        Wallet,
        Warehouse,
        Webhook,
        Wifi,
        Workflow,
        Wrench,
        Zap
    ]
);

/// The providers' and model makers' marks (`assets/providers`, from
/// LobeHub's icons, MIT): one per [`Brand`], in color where the mark has
/// one; a mono mark takes the text color.
macro_rules! provider_icons {
    ($($brand:ident => $file:literal, $color:literal;)*) => {
        const PROVIDER_FILES: &[(&str, &[u8])] = &[$((
            concat!("providers/", $file, ".svg"),
            include_bytes!(concat!("../../assets/providers/", $file, ".svg")),
        ),)*];

        /// The asset path of `brand`'s mark, and whether it is in color.
        pub fn provider_icon(brand: Brand) -> (&'static str, bool) {
            match brand {
                $(Brand::$brand => (concat!("providers/", $file, ".svg"), $color),)*
            }
        }
    };
}

provider_icons! {
    Anthropic => "claude-color", true;
    OpenAi => "openai", false;
    Gemini => "gemini-color", true;
    Vertex => "vertexai-color", true;
    Bedrock => "bedrock-color", true;
    Azure => "azure-color", true;
    Nvidia => "nvidia-color", true;
    DeepSeek => "deepseek-color", true;
    Copilot => "githubcopilot", false;
    Xai => "xai", false;
    Groq => "groq", false;
    Cerebras => "cerebras-color", true;
    OpenRouter => "openrouter", false;
    Vercel => "vercel", false;
    Zai => "zai", false;
    Mistral => "mistral-color", true;
    MiniMax => "minimax-color", true;
    Kimi => "kimi", false;
    HuggingFace => "huggingface-color", true;
    Fireworks => "fireworks", false;
    Together => "together-color", true;
    Baseten => "baseten", false;
    OpenCode => "opencode", false;
    Meta => "meta-color", true;
    Cloudflare => "cloudflare-color", true;
    Qwen => "qwen-color", true;
    Xiaomi => "xiaomimimo", false;
    Ling => "ling-color", true;
}

pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        if let Some(bytes) = DiagramIcons.load(path)? {
            return Ok(Some(bytes));
        }
        if let Some((_, bytes)) = PROVIDER_FILES.iter().find(|(file, _)| *file == path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.extend(DiagramIcons.list(path)?);
        paths.extend(
            PROVIDER_FILES
                .iter()
                .filter(|(file, _)| file.starts_with(path))
                .map(|(file, _)| SharedString::from(*file)),
        );
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::AssetSource;

    /// Every glyph the composer's voice states render must be embedded: a
    /// name outside the asset sets compiles but paints an empty button.
    #[test]
    fn voice_state_icons_are_embedded() {
        for path in [
            "icons/mic.svg",
            "icons/circle-stop.svg",
            "icons/loader-circle.svg",
            "icons/download.svg",
            "icons/check.svg",
        ] {
            let bytes = AppAssets
                .load(path)
                .unwrap_or_else(|error| panic!("{path} is not embedded: {error}"));
            assert!(
                bytes.is_some(),
                "{path} must be embedded for the voice states"
            );
        }
    }

    #[test]
    fn review_accept_all_icon_is_bundled() {
        let path = gpui_kit::assets::IconName::CheckCheck.path();
        let svg = AppAssets
            .load(&path)
            .unwrap()
            .expect("Accept all icon is bundled");
        assert!(std::str::from_utf8(&svg).unwrap().contains("<svg"));
    }

    #[test]
    fn agent_ui_shapes_icon_is_bundled() {
        let path = gpui_kit::assets::IconName::Shapes.path();
        let svg = AppAssets
            .load(&path)
            .unwrap()
            .expect("Agent UI icon is bundled");
        assert!(std::str::from_utf8(&svg).unwrap().contains("<svg"));
    }

    /// Every icon Configuration › Dictation draws resolves to an embedded
    /// SVG: one missing from both GPUI Kit's default bundle and
    /// `ExtraIcons` draws blank.
    #[test]
    fn the_dictation_page_s_icons_resolve_to_embedded_assets() {
        for icon in [
            gpui_kit::assets::IconName::AudioLines,
            gpui_kit::assets::IconName::Languages,
            gpui_kit::assets::IconName::Speech,
            gpui_kit::assets::IconName::HardDriveDownload,
            gpui_kit::assets::IconName::CirclePower,
            gpui_kit::assets::IconName::MessageCircle,
            gpui_kit::assets::IconName::Maximize2,
            gpui_kit::assets::IconName::Star,
            gpui_kit::assets::IconName::ChevronDown,
            gpui_kit::assets::IconName::Cpu,
            gpui_kit::assets::IconName::Gauge,
            gpui_kit::assets::IconName::Download,
            gpui_kit::assets::IconName::Trash,
            gpui_kit::assets::IconName::RefreshCw,
            gpui_kit::assets::IconName::CircleCheck,
            gpui_kit::assets::IconName::CircleAlert,
            gpui_kit::assets::IconName::TriangleAlert,
            gpui_kit::assets::IconName::Minus,
            gpui_kit::assets::IconName::Plus,
            gpui_kit::assets::IconName::X,
            // The composer's microphone, its bubble and the Test.
            gpui_kit::assets::IconName::Mic,
            gpui_kit::assets::IconName::MicOff,
            gpui_kit::assets::IconName::Square,
        ] {
            let path = icon.path();
            let bytes = AppAssets
                .load(&path)
                .ok()
                .flatten()
                .unwrap_or_else(|| panic!("{path} is not embedded"));
            assert!(bytes.starts_with(b"<svg"), "{path} is not an SVG");
        }
    }
}
