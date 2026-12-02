use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum UiLanguage {
    English,
    SimplifiedChinese,
}

impl UiLanguage {
    pub fn label(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::SimplifiedChinese => "简体中文",
        }
    }
}

pub fn translate(key: &str, language: UiLanguage) -> &'static str {
    match language {
        UiLanguage::English => english(key),
        UiLanguage::SimplifiedChinese => chinese(key),
    }
}

fn english(key: &str) -> &'static str {
    match key {
        "app-title" => "Lyrics Generator",
        "import-audio" => "Import audio",
        "generate" => "Generate lyrics and singing",
        "open-output" => "Open output folder",
        "models" => "Models",
        "project" => "Project",
        "lyrics" => "Lyrics",
        "render" => "Render",
        "status-idle" => "Ready",
        "status-running" => "Processing",
        "status-complete" => "Complete",
        "status-failed" => "Failed",
        "language" => "Language",
        "theme" => "Theme",
        "density" => "Rhythm density",
        "no-project" => "Import a song to begin.",
        "audio-file" => "Audio file",
        "output-directory" => "Output directory",
        "vocal-score" => "Vocal score",
        "validation" => "Validation",
        "download" => "Download",
        "cancel" => "Cancel",
        "license" => "License",
        "compatibility" => "Compatibility",
        "save-project" => "Save project",
        "load-project" => "Load project",
        _ => "Missing translation",
    }
}

fn chinese(key: &str) -> &'static str {
    match key {
        "app-title" => "歌词生成器",
        "import-audio" => "导入音频",
        "generate" => "生成歌词和演唱",
        "open-output" => "打开输出目录",
        "models" => "模型",
        "project" => "项目",
        "lyrics" => "歌词",
        "render" => "渲染",
        "status-idle" => "就绪",
        "status-running" => "处理中",
        "status-complete" => "完成",
        "status-failed" => "失败",
        "language" => "语言",
        "theme" => "主题",
        "density" => "节奏密度",
        "no-project" => "导入歌曲后开始。",
        "audio-file" => "音频文件",
        "output-directory" => "输出目录",
        "vocal-score" => "演唱旋律",
        "validation" => "校验",
        "download" => "下载",
        "cancel" => "取消",
        "license" => "许可证",
        "compatibility" => "兼容性",
        "save-project" => "保存项目",
        "load-project" => "加载项目",
        _ => "缺少翻译",
    }
}
