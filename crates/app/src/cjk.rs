//! A text in Chinese, Japanese and Korean, and sets of fonts to time it with:
//! those of the system, which are to have none for it, alone and with others.
//!
//! `AI_TEST_FONTS` names a folder for the others. It has a folder for each
//! package of them, with the files somewhere below. None of these packages may
//! be installed, or the first set has it as well.
#![cfg(target_os = "linux")]

use std::{
    borrow::Cow,
    collections::HashSet,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use gpui::{
    Bounds, DevicePixels, Font, FontId, FontMetrics, FontRun, GlyphId, LineLayout,
    MissingGlyphSink, Pixels, PlatformTextSystem, RenderGlyphParams, Size, TextRenderingMode,
    TextSystem, px,
};

use crate::view::terminal_font;

/// The most samples of a row, and the time after which it has enough.
pub(crate) const SAMPLES: usize = 200;
const LONG: Duration = Duration::from_secs(5);

/// No row is wider than 80 columns, so that a terminal shows it as it is.
const README: &str = "\
# Harbour 渡轮时刻表

Harbour 是一个查看港口渡轮时刻的小工具。它在终端里运行，也可以作为库放进
您自己的程序。所有数据都保存在本地，没有网络的时候照样能用。

## 安装

请先下载最新版本，解压以后把文件夹放到喜欢的位置。第一次启动需要几秒钟，
因为程序要读取全部航线并且建立索引，以后打开就很快了。如果您在程序运行的
时候更新了数据，它会自动重新读取，不需要您再启动一次。

- 支持 Linux 和 macOS，不需要管理员权限
- 每天自动更新班次，旧的记录保存三十天
- 遇到大风停航，列表会用红色标出受影响的船
- 所有的时刻都是本地时间，可以在设置里修改

## 设置

设置保存在用户目录下的 TOML 文件里。如果某一项出了问题，程序会说明是哪一
行，并且继续使用原来的设置。修改以后不需要重新启动程序，它会自己读取新的
文件。如果您想把设置放到别的位置，可以在启动的时候说明文件的位置。

## 问题

如果列表里没有您要的船，请先看看数据是不是最新的，然后重新启动程序再试一次。
出了别的问题，请说明您的系统、程序的版本和出现问题的时间，我们会在三天以内回
答。

# 日本語

Harbour は港を出る船の時刻を調べるための小さな道具です。端末で動き、ほか
のプログラムの中で使うこともできます。データは手元の機械に置かれるので、
電波の届かない島でも使えます。

## 使い方

出発する港の名前を入力すると、次の三便が表示されます。矢印キーで行を選び、
Enter を押すと、乗り場や運賃、途中で寄る島の一覧が開きます。もう一度押す
と、前の表示に戻ります。

- 港の名前は漢字でも、ひらがなでも、カタカナでも調べられます
- 休みの日の時刻は、日付を見て自動で表示されます
- 船が出ないときの知らせは、すぐに画面の上に出ます

## 困ったときは

時刻がずれているときは、まず機械の時計の設定を見てください。それでも直ら
ないときは、使っている機械の名前と、画面に出ている表示を知らせてください。
返事には三日ほどかかることがあります。データの中に間違いを見つけたときも、
同じ方法で知らせてください。

# 한국어

Harbour 는 항구를 떠나는 배의 시간을 찾아보는 작은 도구입니다. 터미널에서 실
행하며 다른 프로그램에 넣어 쓸 수도 있습니다. 모든 자료는 컴퓨터에 저장되므
로 인터넷이 없어도 그대로 볼 수 있습니다.

## 시작하기

먼저 최신 버전을 내려받아 압축을 풀고 원하는 폴더로 옮기세요. 처음 시작할 때
는 모든 자료를 읽고 정리하므로 시간이 조금 걸립니다. 그 다음부터는 바로 시작
합니다. 자료를 다시 받으려면 터미널에서 다시 실행하세요.

- 관리자 권한 없이 설치하고 지울 수 있습니다
- 모든 배의 시간은 매일 다시 받고, 지난 자료는 한 달 동안 저장합니다
- 바람이 세서 배가 없는 날은 그 줄이 빨갛게 바뀝니다

## 문제가 있을 때

배의 시간이 맞지 않으면 먼저 컴퓨터의 시간을 확인해 주세요. 그래도 맞지 않으
면 프로그램의 버전과 화면에 나온 내용을 함께 알려 주세요. 답을 드리는 데 사
흘쯤 걸릴 수 있습니다. 자료에서 틀린 것을 찾았을 때도 같은 방법으로 알려 주
세요.

## 라이선스

누구나 자유롭게 사용하고 고치고 다른 프로그램에 넣을 수 있습니다. 고칠 것을
찾으면 언제든지 알려 주세요. 작은 것이라도 받겠습니다.
";

/// The README, and for each other `n` one like it: the same characters in the
/// same lines, but turned, or a line would be shaped already.
pub(crate) fn readme(n: usize) -> String {
    let turned = |line: &str| {
        let start = line.find(|c: char| !matches!(c, '#' | '-' | ' '));
        let (mark, words) = line.split_at(start.unwrap_or(line.len()));
        let mut words: Vec<char> = words.chars().collect();
        let by = n % words.len().max(1);
        words.rotate_left(by);
        mark.chars().chain(words).chain(['\n']).collect::<String>()
    };
    README.lines().map(turned).collect()
}

fn is_wide(character: char) -> bool {
    character >= '\u{2e80}'
}

/// A set of fonts, which counts the wide characters it shapes and those of its
/// glyphs that stand for a missing one.
pub(crate) struct Fonts {
    /// The packages that were added to the fonts of the system.
    name: String,
    /// Whether it is to have none for the text.
    lacks: bool,
    system: Arc<dyn PlatformTextSystem>,
    wide: AtomicUsize,
    missing: AtomicUsize,
}

/// The fonts of the system alone, with Noto Sans CJK, which is found by its
/// name, and with one that is not. If `many`, also with many that do not have
/// the text, and with the one that is not found by its name after all of these.
/// Each has shaped one wide character, and the first of them the very first of
/// the process.
pub(crate) fn sets(many: bool) -> Vec<Arc<Fonts>> {
    println!("milliseconds: the middle one, 99th of 100, the slowest");
    let all: [Added; 4] = [
        (&["fonts-noto-cjk"], false),
        (&["fonts-wqy-zenhei"], false),
        (&["fonts-noto-core"], true),
        (&["fonts-noto-core", "fonts-wqy-zenhei"], false),
    ];
    let mut sets = vec![Fonts::new("the system".into(), true, faces(), Vec::new())];
    sets.extend(with(&all[..if many { 4 } else { 2 }]));
    sets
}

/// Noto Sans CJK with others that have some of its signs, but narrower ones. The
/// first of them is found by its name, the second as it comes before.
pub(crate) fn with_narrow_signs() -> Vec<Arc<Fonts>> {
    with(&[
        (&["fonts-noto-mono", "fonts-noto-cjk"], false),
        (&["fonts-noto-core", "fonts-noto-cjk"], false),
    ])
}

/// Some packages, and whether they lack the text.
type Added<'a> = (&'a [&'a str], bool);

/// The fonts of the system with those of each of these.
fn with(all: &[Added]) -> Vec<Arc<Fonts>> {
    let Some(folder) = std::env::var_os("AI_TEST_FONTS") else {
        println!("no other fonts, as AI_TEST_FONTS names no folder");
        return Vec::new();
    };
    let system = faces();
    let one = |(packages, lacks): &Added| {
        let mut fonts = Vec::new();
        for package in *packages {
            let files = files(&Path::new(&folder).join(package));
            assert!(!files.is_empty(), "no fonts in {package}");
            fonts.extend(files.into_iter().map(|file| std::fs::read(file).unwrap()));
        }
        let faces = system + fonts.iter().map(|font| faces_in(font)).sum::<usize>();
        Fonts::new(packages.join(" and "), *lacks, faces, fonts)
    };
    all.iter().map(one).collect()
}

/// The fonts of the system, and all in that folder whose file says that they are
/// monospaced.
pub(crate) fn monospaced() -> Arc<dyn PlatformTextSystem> {
    let system = gpui_linux::linux_platform(gpui::WindowingModes::HEADLESS).text_system();
    if let Some(folder) = std::env::var_os("AI_TEST_FONTS") {
        let mut files = files(Path::new(&folder));
        files.retain(|file| file.file_name().unwrap().to_string_lossy().contains("Mono"));
        let fonts = files.into_iter().map(|file| std::fs::read(file).unwrap());
        system.add_fonts(fonts.map(Cow::Owned).collect()).unwrap();
    }
    system
}

/// Whether the text system reads a file.
fn is_font(file: &str) -> bool {
    let file = file.to_lowercase();
    [".ttf", ".ttc", ".otf", ".otc"]
        .iter()
        .any(|end| file.ends_with(end))
}

/// The fonts in a folder and in all below it.
fn files(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).unwrap_or_else(|error| {
        panic!("{}: {error}", folder.display());
    });
    let mut paths: Vec<PathBuf> = entries.map(|entry| entry.unwrap().path()).collect();
    paths.sort();
    let (folders, mut found): (Vec<_>, Vec<_>) = paths.into_iter().partition(|path| path.is_dir());
    found.retain(|path| is_font(&path.to_string_lossy()));
    found.extend(folders.iter().flat_map(|folder| files(folder)));
    found
}

/// A collection says how many faces it holds. Any other file is one.
fn faces_in(font: &[u8]) -> usize {
    match font {
        [b't', b't', b'c', b'f', _, _, _, _, a, b, c, d, ..] => {
            u32::from_be_bytes([*a, *b, *c, *d]) as usize
        }
        _ => 1,
    }
}

/// How many faces the system has. A variable font is listed once more for each
/// of its styles.
fn faces() -> usize {
    let list = Command::new("fc-list")
        .args(["-f", "%{file} %{index}\n"])
        .output()
        .expect("fc-list of fontconfig is needed");
    let list = String::from_utf8_lossy(&list.stdout);
    let faces = list.lines().filter_map(|line| {
        let (file, index) = line.rsplit_once(' ')?;
        let face = index.parse::<i64>().ok()? & 0xffff;
        is_font(file).then_some((file, face))
    });
    faces.collect::<HashSet<_>>().len()
}

impl Fonts {
    fn new(name: String, lacks: bool, faces: usize, added: Vec<Vec<u8>>) -> Arc<Self> {
        let platform = gpui_linux::linux_platform(gpui::WindowingModes::HEADLESS);
        let system = platform.text_system();
        if !added.is_empty() {
            let added = added.into_iter().map(Cow::Owned).collect();
            system.add_fonts(added).unwrap();
        }
        let letters = TextSystem::new(system.clone());
        let font_id = letters.resolve_font(&terminal_font(&letters, &"DejaVu Sans Mono".into()));
        let fonts = Self {
            name,
            lacks,
            system,
            wide: AtomicUsize::new(0),
            missing: AtomicUsize::new(0),
        };
        let (text, start) = ("海", Instant::now());
        let len = text.len();
        fonts.layout_line(text, px(13.0), &[FontRun { len, font_id }]);
        let time = ms(start);
        println!(
            "First use, {}: {time:.2}; {faces} faces, {}",
            fonts.name,
            fonts.shaped(1)
        );
        Arc::new(fonts)
    }

    /// What was shaped in so many samples, and forget it.
    fn shaped(&self, samples: usize) -> String {
        let [wide, missing] = [&self.wide, &self.missing].map(|count| count.swap(0, Relaxed));
        assert!(wide > 0, "nothing was shaped");
        // Some other font may have a comma of them.
        let is_right = if self.lacks {
            10 * missing >= 9 * wide
        } else {
            missing == 0
        };
        let says = if is_right {
            ""
        } else {
            ", so this says nothing"
        };
        let each = wide / samples;
        format!("{each} wide characters shaped, {missing} of {wide} in all missing{says}")
    }

    /// Time samples until there are enough. The fewest are three, however long
    /// they take.
    pub(crate) fn row(&self, what: &str, mut sample: impl FnMut(usize) -> f64) {
        for count in [&self.wide, &self.missing] {
            count.store(0, Relaxed);
        }
        let (mut times, start) = (Vec::new(), Instant::now());
        while times.len() < 3 || times.len() < SAMPLES && start.elapsed() < LONG {
            times.push(sample(times.len()));
        }
        times.sort_by(f64::total_cmp);
        let count = times.len();
        let at = |part: usize| times[(count * part).div_ceil(100) - 1];
        // Of fewer than a hundred the 99th is the slowest.
        let most = if count < 100 {
            "-".into()
        } else {
            format!("{:.2}", at(99))
        };
        println!(
            "{what}, {}: {:.2}, {most}, {:.2}; {count} samples, each {}",
            self.name,
            at(50),
            at(100),
            self.shaped(count)
        );
    }
}

pub(crate) fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1e3
}

impl PlatformTextSystem for Fonts {
    fn layout_line(&self, text: &str, font_size: Pixels, runs: &[FontRun]) -> LineLayout {
        let line = self.system.layout_line(text, font_size, runs);
        let wide = text.chars().filter(|c| is_wide(*c)).count();
        let glyphs = line.runs.iter().flat_map(|run| &run.glyphs);
        let missing = glyphs.filter(|glyph| glyph.id == GlyphId(0)).count();
        self.wide.fetch_add(wide, Relaxed);
        self.missing.fetch_add(missing, Relaxed);
        line
    }

    fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> gpui::Result<()> {
        self.system.add_fonts(fonts)
    }
    fn set_missing_glyph_sink(&self, sink: Option<Arc<dyn MissingGlyphSink>>) {
        self.system.set_missing_glyph_sink(sink);
    }
    fn all_font_names(&self) -> Vec<String> {
        self.system.all_font_names()
    }
    fn font_id(&self, font: &Font) -> gpui::Result<FontId> {
        self.system.font_id(font)
    }
    fn prewarm_fonts(&self, fonts: &[FontId]) {
        self.system.prewarm_fonts(fonts);
    }
    fn font_metrics(&self, font: FontId) -> FontMetrics {
        self.system.font_metrics(font)
    }
    fn typographic_bounds(&self, font: FontId, glyph: GlyphId) -> gpui::Result<Bounds<f32>> {
        self.system.typographic_bounds(font, glyph)
    }
    fn advance(&self, font: FontId, glyph: GlyphId) -> gpui::Result<Size<f32>> {
        self.system.advance(font, glyph)
    }
    fn glyph_for_char(&self, font: FontId, character: char) -> Option<GlyphId> {
        self.system.glyph_for_char(font, character)
    }
    fn glyph_raster_bounds(&self, glyph: &RenderGlyphParams) -> gpui::Result<Bounds<DevicePixels>> {
        self.system.glyph_raster_bounds(glyph)
    }
    fn rasterize_glyph(
        &self,
        glyph: &RenderGlyphParams,
        bounds: Bounds<DevicePixels>,
    ) -> gpui::Result<(Size<DevicePixels>, Vec<u8>)> {
        self.system.rasterize_glyph(glyph, bounds)
    }
    fn recommended_rendering_mode(&self, font: FontId, size: Pixels) -> TextRenderingMode {
        self.system.recommended_rendering_mode(font, size)
    }
}
