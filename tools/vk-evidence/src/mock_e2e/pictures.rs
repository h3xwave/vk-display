use super::*;

fn png(path: &Path, color: Rgb) -> Result<()> {
    let mut encoder = png::Encoder::new(fs::File::create(path)?, 1, 1);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&color)?;
    writer.finish()?;
    Ok(())
}

impl Trial<'_> {
    pub(super) fn reload(&self, state: &Value, alternate: bool, expected: bool) -> Result<Value> {
        let mut request = json!({"op":"reload_image","instance":state["instance"],"base":state["revision"],"card":0});
        if alternate {
            request["slot"] = "alternate".into();
        }
        let mut reply = self.ctl.request(request)?;
        ensure!(reply["ok"] == expected, "unexpected picture reload result");
        if expected {
            ensure!(reply["state"]["revision"] == state["revision"]);
        }
        Ok(reply["state"].take())
    }

    fn check_hidden_paths(&self, backup: &str, saved_backup: &str) -> Result<()> {
        let state = self.wait(|s| s["persisted"] == true)?;
        let private = &state["config"];
        let saved = self.p.saved()?;
        let bytes = self.p.daemon_cli(&["status"])?;
        let printed = std::str::from_utf8(&bytes)?;
        let reply: Value = serde_json::from_str(printed)?;
        let public = &reply["state"]["config"];
        for (path, name) in [
            ("/cards/0/image", backup),
            ("/presets/0/cards/0/image", saved_backup),
        ] {
            let card = public.pointer(path).context("missing image card")?;
            ensure!(card["path"] == "picture.png");
            ensure!(card["temperature_swap"] == json!({"sensor":"cpu","threshold_c":54}));
            for obj in [private, &saved] {
                ensure!(
                    obj.pointer(path).context("missing private image card")?["temperature_swap"]["alternate_path"]
                        == name
                );
            }
            ensure!(
                !printed.contains(name),
                "status must not contain alternate paths"
            );
        }
        Ok(())
    }

    pub(super) fn picture_checks(&self, config: &Value) -> Result<Value> {
        let root = self.p.root.path();
        let path = root.join("picture.png");
        png(&path, RED)?;
        let mut image = config.clone();
        image["display"]["flip"] = false.into();
        image["cards"] = json!([{"metric":"image","image":{"path":"picture.png"},
            "placement":{"x":50,"y":60,"width":160,"height":100}}]);
        let previous = self.apply(&image)?;
        ensure!(self.snap()?.pixel(130, 110) == RED);
        image["background"]["dim"] = 7.into();
        let current = self.ctl.edit(&previous, &image)?;
        self.advanced(&current)?;
        png(&path, BLUE)?;
        self.reload(&previous, false, false)?;
        ensure!(self.state()?["config"]["background"]["dim"] == 7);
        ensure!(self.snap()?.pixel(130, 110) == RED);
        self.advanced(&self.reload(&current, false, true)?)?;
        ensure!(self.snap()?.pixel(130, 110) == BLUE);
        println!("picture card reload updates actual pixels without a config revision: PASS");

        let mut conditional = image.clone();
        conditional["sensor"]["interval_ms"] = 1000.into();
        conditional["display"]["dirty_check"] = true.into();
        let backup = "conditional.png";
        let saved_backup = "second-hot-picture.png";
        let orange = [241, 90, 8];
        let green = [26, 218, 101];
        png(&root.join(backup), orange)?;
        png(&root.join(saved_backup), green)?;
        let cpu = json!({"sensor":"cpu","threshold_c":54,"alternate_path":backup});
        conditional["cards"][0]["image"]["temperature_swap"] = cpu.clone();
        let mut card = conditional["cards"][0].clone();
        card["image"]["temperature_swap"]["alternate_path"] = saved_backup.into();
        conditional["presets"] = json!([{"name":"Temperature picture","cards":[card]}]);
        self.apply(&conditional)?;
        ensure!(self.state()?["reading"]["cpu_temp"] == 54);
        ensure!(self.snap()?.pixel(130, 110) == orange);
        self.check_hidden_paths(backup, saved_backup)?;
        let current = self.state()?;
        self.unchanged(&current, 1150)?;
        fs::write(root.join(backup), b"damaged PNG")?;
        self.reload(&current, true, false)?;
        ensure!(self.snap()?.pixel(130, 110) == orange);
        png(&root.join(backup), green)?;
        self.reload(&current, true, true)?;
        self.advanced(&current)?;
        ensure!(self.snap()?.pixel(130, 110) == green);
        conditional["cards"][0]["image"]["temperature_swap"] =
            json!({"sensor":"gpu","threshold_c":59,"alternate_path":backup});
        self.apply(&conditional)?;
        ensure!(
            self.state()?["reading"]["gpu_temp"]
                .as_f64()
                .is_some_and(|t| t < 59.0)
        );
        ensure!(self.snap()?.pixel(130, 110) == BLUE);
        println!(
            "temperature PNG switches actual pixels at equality and retains dirty-frame and reload behavior: PASS"
        );

        let tint: Rgb = [33, 137, 206];
        conditional["cards"][0]["image"]["tint"] = json!(tint);
        self.apply(&conditional)
            .context("mock picture tint: apply or wait for a frame")?;
        ensure!(
            self.snap()
                .context("mock picture tint: read preview")?
                .pixel(130, 110)
                == tint
        );
        let colored = self
            .state()
            .context("mock picture tint: read current state")?;
        conditional["cards"][0]["image"]["temperature_swap"] = cpu;
        self.ctl
            .edit(&colored, &conditional)
            .context("mock picture tint: switch alternate")?;
        self.wait(|s| s["persisted"] == true)
            .context("mock picture tint: wait for saved switch")?;
        self.unchanged(&colored, 1150)
            .context("mock picture tint: verify unchanged frame")?;
        ensure!(
            self.snap()
                .context("mock picture tint: read final preview")?
                .pixel(130, 110)
                == tint
        );
        println!(
            "single-color pictures preserve the same pixels and frame ID across the alternate switch: PASS"
        );

        let plain: Rgb = [10, 20, 32];
        conditional["cards"][0]["image"]["scale"] = 200.into();
        conditional["cards"][0]["image"]["rounded_clip"] = true.into();
        conditional["background"]["solid"] = json!(plain);
        conditional["background"]["gradient"] = Value::Null;
        conditional["background"]["dim"] = 0.into();
        conditional["background"]["effect"] = "off".into();
        self.apply(&conditional)?;
        let picture = self.snap()?;
        ensure!(picture.pixel(50, 60) == plain && picture.pixel(130, 110) == tint);
        ensure!(![plain, tint].contains(&picture.pixel(53, 63)));
        self.unchanged(&self.state()?, 1150)?;
        println!(
            "picture rounded clipping antialiases actual corners without a new frame cadence: PASS"
        );

        #[cfg(windows)]
        self.static_svg(&image)?;
        Ok(image)
    }

    #[cfg(windows)]
    fn static_svg(&self, image: &Value) -> Result<()> {
        let file = self.p.root.path().join("outline.svg");
        let write = |body: &str| {
            fs::write(
                &file,
                format!(
                    r#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="16">{body}</svg>"#
                ),
            )
        };
        let shape = |hex: &str| write(&format!(r#"<path d="M0 0H16V16H0Z" fill="{hex}"/>"#));
        shape("#f51407")?;
        let mut config = image.clone();
        config["background"]["solid"] = json!([12, 18, 24]);
        config["background"]["gradient"] = Value::Null;
        config["background"]["dim"] = 0.into();
        config["cards"][0]["image"]["path"] = "outline.svg".into();
        self.apply(&config)?;
        let picture = self.snap()?;
        ensure!(picture.pixel(100, 110) == RED && picture.pixel(160, 110) == [12, 18, 24]);
        let current = self.state()?;
        write("<text>中文</text>")?;
        self.reload(&current, false, false)?;
        ensure!(self.snap()?.pixel(100, 110) == RED);
        shape("#043aef")?;
        self.advanced(&self.reload(&current, false, true)?)?;
        ensure!(self.snap()?.pixel(100, 110) == BLUE);
        println!(
            "static SVG geometry, transparent fill and validated reload use the real mock frame: PASS"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_round_trips_one_rgb_pixel() {
        let root = Scratch::new().unwrap();
        let path = root.path().join("pixel.png");
        png(&path, RED).unwrap();
        let input = std::io::BufReader::new(fs::File::open(path).unwrap());
        let mut reader = png::Decoder::new(input).read_info().unwrap();
        let mut pixel = [0; 3];
        reader.next_frame(&mut pixel).unwrap();
        assert_eq!(pixel, RED);
    }
}
