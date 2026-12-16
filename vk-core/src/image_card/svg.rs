//! Static SVG input for picture cards, without resource loading or a browser.
use crate::{HEIGHT, WIDTH};
use image::RgbaImage;
use resvg::tiny_skia;
use roxmltree::{Document, ParsingOptions};
use std::{
    collections::BTreeMap,
    io::{self, Read},
};

pub(super) const FILE_BYTES: u64 = 512 * 1024;
const MAX_EDGE: f32 = 4096.;
const XML_NODES: u32 = 2048;
const XML_DEPTH: usize = 24;
const ISOLATED_LAYERS: usize = 2;
const SVG_NS: &str = "http://www.w3.org/2000/svg";

pub(super) fn decode(reader: impl Read) -> io::Result<RgbaImage> {
    rasterize(&static_tree(reader)?)
}

fn static_tree(reader: impl Read) -> io::Result<usvg::Tree> {
    let mut source = String::new();
    reader.take(FILE_BYTES + 1).read_to_string(&mut source)?;
    if source.len() as u64 > FILE_BYTES {
        return Err(io::Error::other("SVG 文件超过 512 KiB"));
    }
    let doc = Document::parse_with_options(
        &source,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: XML_NODES,
            ..Default::default()
        },
    )
    .map_err(|e| io::Error::other(format!("SVG XML 无效或节点过多：{e}")))?;
    validate(&doc)?;

    let opts = usvg::Options {
        resources_dir: None,
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    let tree = usvg::Tree::from_xmltree(&doc, &opts).map_err(io::Error::other)?;
    if !tree.filters().is_empty() {
        return Err(io::Error::other(
            "静态 SVG 暂不支持滤镜，请去掉滤镜或导出 PNG",
        ));
    }
    if tree.root().children().is_empty() {
        return Err(io::Error::other("SVG 没有可渲染的静态路径或图形"));
    }
    check_layers(tree.root(), 0)?;
    Ok(tree)
}

fn rasterize(tree: &usvg::Tree) -> io::Result<RgbaImage> {
    let (w, h) = (tree.size().width(), tree.size().height());
    let scale = (WIDTH as f32 / w).min(HEIGHT as f32 / h);
    if w > MAX_EDGE || h > MAX_EDGE || !scale.is_finite() || scale <= 0. {
        return Err(io::Error::other("SVG 画布尺寸无效或单边超过 4096 像素"));
    }
    let rw = (w * scale).ceil().clamp(1., WIDTH as f32) as u32;
    let rh = (h * scale).ceil().clamp(1., HEIGHT as f32) as u32;
    let mut raster =
        tiny_skia::Pixmap::new(rw, rh).ok_or_else(|| io::Error::other("无法创建 SVG 图像"))?;
    resvg::render(
        tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut raster.as_mut(),
    );
    // The existing PNG/GIF compositor receives straight, not premultiplied, alpha.
    RgbaImage::from_raw(rw, rh, raster.take_demultiplied())
        .ok_or_else(|| io::Error::other("无法读取 SVG 像素"))
}

/// Store normalized vector geometry only. The graphics tree contains no editor
/// metadata; its remaining user-supplied IDs are replaced along with local references.
pub(super) fn portable(reader: impl Read) -> io::Result<Vec<u8>> {
    let tree = static_tree(reader)?;
    let before = rasterize(&tree)?;
    let text = tree.to_string(&usvg::WriteOptions {
        indent: usvg::Indent::None,
        ..Default::default()
    });
    if text.len() as u64 > FILE_BYTES {
        return Err(io::Error::other("净化后的 SVG 超过 512 KiB，请先简化素材"));
    }

    // Positions refer to writer output, not the raw source. Replace only whole
    // XML attribute values, leaving geometry and presentation untouched.
    let doc = Document::parse(&text).map_err(io::Error::other)?;
    let mut ids = BTreeMap::new();
    for id in doc.descendants().filter_map(|node| node.attribute("id")) {
        let next = ids.len() + 1;
        ids.entry(id).or_insert_with(|| format!("v{next}"));
    }
    let local = |id: &str| {
        ids.get(id)
            .ok_or_else(|| io::Error::other("净化后的 SVG 有无法重命名的内部引用"))
    };
    let mut edits = Vec::new();
    for node in doc.descendants().filter(|node| node.is_element()) {
        for attr in node.attributes() {
            let value = attr.value();
            let replacement = match attr.name() {
                "id" => Some(local(value)?.clone()),
                "fill" | "stroke" if value.starts_with("url(") => {
                    let id = value
                        .strip_prefix("url(#")
                        .and_then(|v| v.strip_suffix(')'))
                        .ok_or_else(|| io::Error::other("净化后的 SVG 有无法重命名的内部引用"))?;
                    Some(format!("url(#{})", local(id)?))
                }
                "href" => {
                    let id = value
                        .strip_prefix('#')
                        .ok_or_else(|| io::Error::other("净化后的 SVG 有无法重命名的内部引用"))?;
                    Some(format!("#{}", local(id)?))
                }
                _ => None,
            };
            if let Some(replacement) = replacement {
                edits.push((attr.range_value(), replacement));
            }
        }
    }
    drop(doc);
    edits.sort_unstable_by_key(|(range, _)| range.start);
    let mut portable = text;
    for (range, replacement) in edits.into_iter().rev() {
        portable.replace_range(range, &replacement);
    }

    // If serialization cannot faithfully represent this ordinary drawing in
    // our supported static subset, don't offer a downgraded/silent export.
    if decode(portable.as_bytes())? != before {
        return Err(io::Error::other(
            "净化后的 SVG 不能保持原画面，请先简化 SVG 再打包",
        ));
    }
    Ok(portable.into_bytes())
}

fn validate(doc: &Document<'_>) -> io::Result<()> {
    let root = doc.root_element();
    if root.tag_name().name() != "svg" || root.tag_name().namespace().is_some_and(|ns| ns != SVG_NS)
    {
        return Err(io::Error::other("文件不是 SVG 图像"));
    }
    for node in doc.descendants() {
        if node.pi().is_some_and(|pi| pi.target == "xml-stylesheet") {
            return Err(io::Error::other("SVG 不支持外部样式表"));
        }
        if !node.is_element() || node.tag_name().namespace().is_some_and(|ns| ns != SVG_NS) {
            continue;
        }
        if node.ancestors().nth(XML_DEPTH).is_some() {
            return Err(io::Error::other("SVG 图层嵌套过深"));
        }
        let name = node.tag_name().name();
        match name {
            "svg" | "g" | "defs" | "title" | "desc" | "metadata" | "style" | "path" | "rect"
            | "circle" | "ellipse" | "line" | "polyline" | "polygon" | "linearGradient"
            | "radialGradient" | "stop" => {}
            "text" | "tspan" | "textPath" => {
                return Err(io::Error::other(
                    "SVG 暂不显示文字（含中文）；请先将文字转成路径或导出 PNG",
                ));
            }
            "image" => return Err(io::Error::other("SVG 不支持内嵌图片或文件／网络资源")),
            "script" | "animate" | "animateMotion" | "animateTransform" | "set" => {
                return Err(io::Error::other("仅支持静态 SVG，不支持脚本或动画"));
            }
            _ => {
                return Err(io::Error::other(format!(
                    "静态 SVG 暂不支持 <{name}> 元素，请转为路径或导出 PNG"
                )));
            }
        }
        for attr in node.attributes() {
            if attr.name().starts_with("on") {
                return Err(io::Error::other("SVG 不支持交互或脚本事件"));
            }
            if attr.name() == "href" && !fragment(attr.value()) {
                return Err(io::Error::other(
                    "SVG 只接受文件内 #ID 引用，不读取外部资源",
                ));
            }
            if matches!(attr.name(), "style" | "fill" | "stroke") {
                check_style(attr.value())?;
            }
        }
        if name == "style" {
            for child in node.children().filter(|n| n.is_text()) {
                check_style(child.text().unwrap_or_default())?;
            }
        }
    }
    Ok(())
}

fn fragment(value: &str) -> bool {
    value
        .trim()
        .strip_prefix('#')
        .is_some_and(|id| !id.is_empty() && !id.chars().any(char::is_whitespace))
}

fn check_style(value: &str) -> io::Result<()> {
    let lower = value.to_ascii_lowercase();
    if lower.contains("@import") || lower.contains("@font-face") || lower.contains("@keyframes") {
        return Err(io::Error::other("SVG 不支持外部样式、字体或动画"));
    }
    for (index, _) in lower.match_indices("url(") {
        let local = value[index + 4..]
            .split_once(')')
            .is_some_and(|(url, _)| fragment(url.trim().trim_matches(['\'', '"'])));
        if !local {
            return Err(io::Error::other(
                "SVG 只接受文件内 #ID 引用，不读取外部资源",
            ));
        }
    }
    Ok(())
}

fn check_layers(group: &usvg::Group, parent: usize) -> io::Result<()> {
    let layers = parent + usize::from(group.should_isolate());
    if layers > ISOLATED_LAYERS {
        return Err(io::Error::other(
            "SVG 透明图层嵌套过深，请简化素材或导出 PNG",
        ));
    }
    for node in group.children() {
        if let usvg::Node::Group(child) = node {
            check_layers(child, layers)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_styles_gradients_and_transparent_pixels_are_rasterized() {
        let input = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 10">
            <defs><linearGradient id="local"><stop stop-color="#2430e0"/><stop offset="1" stop-color="#24e030"/></linearGradient></defs>
            <style>.outline {fill:#ec200a;fill-opacity:0.5}</style>
            <path class="outline" d="M1 2H8V8H1Z"/>
            <g transform="translate(10 0)"><rect width="9" height="10" fill="url(#local)"/></g>
        </svg>"##;
        let picture = decode(input.as_slice()).unwrap();
        assert_eq!(picture.dimensions(), (720, 360));
        let semi = picture.get_pixel(144, 180).0;
        for (channel, expected) in semi.into_iter().zip([236_u8, 32, 10, 128]) {
            assert!(channel.abs_diff(expected) <= 2, "{semi:?}");
        }
        assert_eq!(picture.get_pixel(3, 3).0, [0; 4]);
        let blue = picture.get_pixel(377, 180).0;
        let green = picture.get_pixel(660, 180).0;
        assert!(blue[2] > blue[1] && green[1] > green[2]);
        assert_eq!((blue[3], green[3]), (255, 255));
    }

    #[test]
    fn portable_svg_retains_vector_geometry_gradient_and_alpha_without_author_names() {
        let original = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="8">
          <title>fixture-author-title</title><desc>fixture-original-description</desc>
          <metadata>fixture-private-metadata</metadata>
          <!-- fixture-private-comment -->
          <defs><linearGradient id="author-gradient"><stop stop-color="#f04020"/>
            <stop offset="1" stop-color="#3050d0"/></linearGradient></defs>
          <path id="author-path" d="M0 0H8V8H0Z" fill="url(#author-gradient)" fill-opacity=".5"/>
        </svg>"##;
        let safe = portable(original.as_slice()).unwrap();
        let text = std::str::from_utf8(&safe).unwrap();
        assert!(text.contains("<linearGradient") && text.contains("<path"));
        assert!(!text.contains("fixture-") && !text.contains("author-"));
        assert_eq!(
            decode(original.as_slice()).unwrap(),
            decode(safe.as_slice()).unwrap()
        );
        assert_eq!(portable(safe.as_slice()).unwrap(), safe);
    }

    #[test]
    fn refuses_referenced_assets_animation_and_unconverted_text_with_a_reason() {
        for (content, message) in [
            ("<image href='other.png'/>", "不支持内嵌图片"),
            (
                "<image href='https://example.invalid/logo.png'/>",
                "不支持内嵌图片",
            ),
            ("<style>@import 'theme.css';</style>", "不支持外部样式"),
            (
                "<style>@font-face {font-family: demo; src: url(demo.woff2);}</style>",
                "不支持外部样式",
            ),
            (
                "<rect width='8' height='8' fill='url(art.svg#paint)'/>",
                "文件内 #ID",
            ),
            ("<text x='1' y='5'>未转路径的中文</text>", "将文字转成路径"),
            (
                "<animate attributeName='opacity' dur='1s'/>",
                "不支持脚本或动画",
            ),
            (
                "<script>/* static test fixture */</script>",
                "不支持脚本或动画",
            ),
        ] {
            let svg = format!("<svg xmlns='{SVG_NS}' width='20' height='10'>{content}</svg>");
            let err = decode(svg.as_bytes()).unwrap_err();
            assert!(err.to_string().contains(message), "{err}");
        }
    }

    #[test]
    fn rejects_normal_filters_from_attributes_and_css_before_rasterizing() {
        for body in [
            "<rect width='8' height='8' filter='blur(1px)'/>",
            "<rect width='8' height='8' style='filter:blur(1px)'/>",
            "<style>.soft{filter:blur(1px)}</style><rect class='soft' width='8' height='8'/>",
        ] {
            let svg = format!("<svg xmlns='{SVG_NS}' width='20' height='10'>{body}</svg>");
            let err = decode(svg.as_bytes()).unwrap_err();
            assert!(err.to_string().contains("不支持滤镜"), "{err}");
        }
    }

    #[test]
    fn protects_the_byte_size_canvas_nodes_and_raster_layer_limits() {
        let svg = |data: &str, width| {
            format!("<svg xmlns='{SVG_NS}' width='{width}' height='10'>{data}</svg>")
        };
        let rect = "<rect width='8' height='8' fill='#2060c0'/>";
        assert!(decode(svg(rect, 4096).as_bytes()).is_ok());
        assert!(decode(svg(rect, 4097).as_bytes()).is_err());
        assert!(decode(svg(&rect.repeat(XML_NODES as usize), 10).as_bytes()).is_err());
        assert!(decode(vec![b' '; FILE_BYTES as usize + 1].as_slice()).is_err());
        assert!(decode(b"<svg><g>".as_slice()).is_err());
        let layered = format!(
            "{}{}{}",
            "<g opacity='.5'>".repeat(3),
            rect,
            "</g>".repeat(3)
        );
        assert!(
            decode(svg(&layered, 10).as_bytes())
                .unwrap_err()
                .to_string()
                .contains("透明图层")
        );
    }
}
