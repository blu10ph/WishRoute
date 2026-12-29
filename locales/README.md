# 自定义语言 / Custom locales

程序启动时会扫描可执行文件同级的 `locales/` 文件夹（环境变量 `WISHROUTE_LOCALES_DIR`
可覆盖该位置），其中每个语言对应一个 BCP-47 标签命名的子目录（或单个 `<locale>.ftl` 文件）：

```
locales/
├── zh-CN/main.ftl
├── en-US/main.ftl
└── eo/main.ftl        ← 新增：世界语，重启程序后出现在语言选择器中
```

新增一种语言：

1. 复制 `en-US/main.ftl` 到 `locales/<locale>/main.ftl`（`<locale>` 如 `eo`、`pt-PT`）；
2. 翻译等号右侧文本，**保留键名**（如 `gui-refresh = ...`）与插值占位符（如 `{ $count }`、`{ $detail }`）；
3. 重启程序（CLI 可用 `--lang <locale>`，GUI 在「设置 → 语言」中选择）。

说明：

- 外部语言与内置语言同名时覆盖内置翻译；未翻译的键自动用内置内容补齐。
- 其余缺失键按 `en-US` → `zh-CN` → 键名 回退。
- 带语法错误的文件/目录会被忽略并在 stderr 说明原因，不影响其它语言。
- 语言文件为 Fluent 格式（`.ftl`）；同一语言目录内可拆分多个 `.ftl`，按文件名排序合并。

Packaged releases ship a copy of this folder next to the executable as a template; programs
built from source already embed all built-in languages, so this folder is optional.
