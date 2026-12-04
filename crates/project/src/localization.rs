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
        "cloud-api" => "Cloud lyric API",
        "cloud-privacy" => "OpenAI-compatible chat completion endpoint. Audio stays local; only musical metadata and lyric constraints are sent.",
        "cloud-provider" => "Cloud provider preset",
        "cloud-endpoint" => "Cloud endpoint",
        "cloud-model" => "Cloud model",
        "cloud-api-key" => "API key",
        "cloud-key-storage" => "The key is masked, kept only in memory, and is never saved in project files. Provider environment variables are used when this field is empty.",
        "enable-cloud-api" => "Enable cloud API",
        "disable-cloud-api" => "Disable cloud API",
        "use-cloud-api" => "Use cloud API",
        "cloud-enabled" => "Cloud API enabled",
        "cloud-configured-disabled" => "Cloud API configured but disabled",
        "cloud-disabled" => "Cloud API disabled",
        "search-hugging-face" => "Search Hugging Face",
        "search-models" => "Search models",
        "search-cloud-models" => "Search cloud models",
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
        "cloud-api" => "云端歌词 API",
        "cloud-privacy" => "兼容 OpenAI 的聊天补全端点。音频保留在本地；只发送音乐元数据和歌词约束。",
        "cloud-provider" => "云端服务商预设",
        "cloud-endpoint" => "云端端点",
        "cloud-model" => "云端模型",
        "cloud-api-key" => "API 密钥",
        "cloud-key-storage" => "密钥会掩码显示，只保存在内存中，不会写入项目文件。此字段为空时使用服务商环境变量。",
        "enable-cloud-api" => "启用云端 API",
        "disable-cloud-api" => "停用云端 API",
        "use-cloud-api" => "使用云端 API",
        "cloud-enabled" => "云端 API 已启用",
        "cloud-configured-disabled" => "云端 API 已配置但停用",
        "cloud-disabled" => "云端 API 已停用",
        "search-hugging-face" => "搜索 Hugging Face",
        "search-models" => "搜索模型",
        "search-cloud-models" => "搜索云端模型",
        "save-project" => "保存项目",
        "load-project" => "加载项目",
        _ => "缺少翻译",
    }
}
