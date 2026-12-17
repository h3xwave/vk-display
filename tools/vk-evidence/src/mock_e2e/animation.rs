use super::*;

/// Two 1x1 GIF frames with a two-entry palette. Durations are centiseconds.
fn gif(repeat: bool, delay: u16) -> Vec<u8> {
    let mut data = b"GIF89a\x01\0\x01\0\x80\0\0".to_vec();
    data.extend(RED);
    data.extend(BLUE);
    if repeat {
        data.extend(b"\x21\xff\x0bNETSCAPE2.0\x03\x01\0\0\0");
    }
    for (index, ticks) in [(0u16, delay), (1, 25)] {
        data.extend(b"\x21\xf9\x04\x04");
        data.extend(ticks.to_le_bytes());
        data.extend(b"\0\0\x2c\0\0\0\0\x01\0\x01\0\0\x02\x02");
        data.extend((4 | index << 3 | 5 << 6).to_le_bytes());
        data.push(0);
    }
    data.push(0x3b);
    data
}

const CALIBRATED_RED: Rgb = [228, 82, 71];
const CALIBRATED_BLUE: Rgb = [68, 113, 225];

impl Trial<'_> {
    fn wait_gif(&self, expected: Rgb) -> Result<()> {
        until(5.0, 50, || {
            Ok((self.snap()?.pixel(130, 110) == expected).then_some(()))
        })
    }

    fn motion(&self, image: &Value) -> Result<Value> {
        let file = self.p.root.path().join("motion.gif");
        fs::write(&file, gif(false, 140))?;
        let mut animated = image.clone();
        animated["display"]["dirty_check"] = true.into();
        animated["display"]["fps"] = 5.into();
        animated["display"]["color"] = json!({"contrast_pct":75,"gamma_pct":150});
        animated["cards"][0]["image"]["path"] = "motion.gif".into();
        self.apply(&animated)?;
        ensure!(self.snap()?.pixel(130, 110) == CALIBRATED_RED);
        self.wait_gif(CALIBRATED_BLUE)?;
        let terminal = self.state()?;
        self.unchanged(&terminal, 350)?;
        let looping = gif(true, 55);
        fs::write(&file, &looping[..looping.len() - 1])?;
        self.reload(&terminal, false, false)?;
        ensure!(self.snap()?.pixel(130, 110) == CALIBRATED_BLUE);
        fs::write(&file, looping)?;
        self.reload(&terminal, false, true)?;
        self.wait_gif(CALIBRATED_RED)?;
        self.action("pause")?;
        let frozen = self.output()?;
        sleep(Duration::from_millis(700));
        ensure!(self.output()?.0 == frozen.0);
        self.action("resume")?;
        self.wait_gif(CALIBRATED_BLUE)?;
        self.wait_gif(CALIBRATED_RED)?;
        animated["cards"][0]["visible"] = false.into();
        self.apply(&animated)?;
        self.unchanged(&self.state()?, 850)?;

        // Both controls are queued before either reply is read. Keep the
        // pause shorter than a tick: time spent paused must not age the GIF.
        fs::write(&file, gif(false, 90))?;
        animated["cards"][0]["visible"] = true.into();
        animated["display"]["fps"] = 1.into();
        self.apply(&animated)?;
        let start = Instant::now();
        let (paused, resumed) = self.ctl.queued("pause", "resume")?;
        ensure!(paused["ok"] == true && paused["state"]["paused"] == true);
        ensure!(resumed["ok"] == true && resumed["state"]["paused"] == false);
        ensure!(frame(&paused["state"])? == frame(&resumed["state"])?);
        ensure!(self.action("pause")?["paused"] == true);
        ensure!(self.snap()?.pixel(130, 110) == CALIBRATED_RED);
        sleep(Duration::from_millis(620).saturating_sub(start.elapsed()));
        ensure!(self.action("resume")?["paused"] == false);
        sleep(Duration::from_millis(1180).saturating_sub(start.elapsed()));
        ensure!(self.snap()?.pixel(130, 110) == CALIBRATED_RED);
        self.wait_gif(CALIBRATED_BLUE)?;
        println!(
            "GIF calibrates shared pixels, holds its final frame and keeps good pixels on failed reload: PASS"
        );
        Ok(animated)
    }

    fn fan_animation(&self, image: &Value) -> Result<()> {
        fs::write(self.p.root.path().join("fan-rpm.gif"), gif(false, 700))?;
        let mut config = image.clone();
        config["display"]["fps"] = 5.into();
        config["display"]["dirty_check"] = true.into();
        config["cards"][0]["image"]["path"] = "fan-rpm.gif".into();
        config["cards"][0]["image"]["gif_speed_role"] = "cpu".into();
        config["cards"]
            .as_array_mut()
            .context("missing cards")?
            .push(json!({
                "metric":"fan","visible":false,"instrument":{"fan_id":"demo:fan-1","fan_role":"cpu"}
            }));
        self.apply(&config)?;
        ensure!(self.snap()?.pixel(130, 110) == RED);
        let first = self.state()?;
        self.unchanged(&first, 350)?;
        until(5.5, 80, || {
            Ok((frame(&self.state()?)? > frame(&first)?).then_some(()))
        })?;
        ensure!(self.snap()?.pixel(130, 110) == BLUE);
        println!(
            "GIF uses the existing demo fan role at double speed without redrawing unchanged pixels: PASS"
        );
        Ok(())
    }

    fn page(&self, name: Option<&str>) -> Result<Value> {
        until(if name.is_some() { 8.0 } else { 5.0 }, 50, || {
            let frame = self.ctl.accepted(json!({"op":"frame"}))?;
            Ok((frame["frame_page"].as_str() == name).then_some(frame))
        })
    }

    pub(super) fn animation_checks(&self, image: &Value, night: &Value) -> Result<()> {
        let animated = self.motion(image)?;
        self.fan_animation(image)?;
        let mut rotation = animated.clone();
        rotation["display"]["fps"] = 5.into();
        rotation["display"]["night_dimming"] = night.clone();
        rotation["cards"][0]["visible"] = false.into();
        rotation["presets"] = json!([
            {"name":"GIF and media","cards":[animated["cards"][0],
                {"metric":"music","placement":{"x":350,"y":60,"width":240,"height":100}}]},
            {"name":"Static","cards":rotation["cards"]}
        ]);
        rotation["page_rotation"] =
            json!({"enabled":true,"interval_secs":5,"pages":["GIF and media","Static"]});
        fs::write(self.p.root.path().join("motion.gif"), gif(false, 70))?;
        let configured = self.apply(&rotation)?;
        ensure!(configured["page_rotation"]["ready"] == true);
        let revision = &configured["revision"];
        let initial = self.ctl.accepted(json!({"op":"frame"}))?;
        ensure!(initial.get("frame_page").is_none() && initial["frame_id"].is_string());
        ensure!(self.state()?["reading"].get("music") == Some(&Value::Null));
        self.wait(|s| s["persisted"] == true)?;
        let saved = fs::read(&self.p.cfg)?;
        let shown = self.page(Some("GIF and media"))?;
        ensure!(shown["frame_id"] != initial["frame_id"] && shown["frame_id"].is_string());
        self.wait_gif(CALIBRATED_BLUE.map(|n| n.div_ceil(2)))?;
        let projected = self.state()?;
        ensure!(
            projected["revision"] == *revision
                && projected["reading"]["music"]["title"]
                    .as_str()
                    .is_some_and(|v| !v.is_empty())
        );
        ensure!(
            projected["config"]["cards"][0]["visible"] == false
                && projected["config"]["display"]["night_dimming"] == *night
        );
        ensure!(fs::read(&self.p.cfg)? == saved);
        self.action("pause")?;
        ensure!(self.ctl.accepted(json!({"op":"output_frame"}))?["frame_page"] == "GIF and media");
        self.action("resume")?;
        let held=self.ctl.accepted(json!({"op":"hold_page_rotation","instance":configured["instance"],"base":revision,"hold":true}))?;
        ensure!(held["state"]["page_rotation"]["held"] == true);
        let restored = self.page(None)?;
        ensure!(
            restored["frame_id"].is_string()
                && restored["frame_id"] != initial["frame_id"]
                && restored["frame_id"] != shown["frame_id"]
        );
        ensure!(
            self.state()?["reading"].get("music") == Some(&Value::Null)
                && fs::read(&self.p.cfg)? == saved
        );
        println!(
            "scheduled saved page supplies a dimmed GIF and read-only media with its own framebuffer ID: PASS"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finite_and_looping_gif_fixtures() {
        let finite = gif(false, 700);
        let repeated = gif(true, 55);
        assert!(
            finite
                .windows(8)
                .any(|s| s == b"\x21\xf9\x04\x04\xbc\x02\0\0")
        );
        assert!(!finite.windows(11).any(|s| s == b"NETSCAPE2.0"));
        assert!(repeated.windows(11).any(|s| s == b"NETSCAPE2.0"));
        for bytes in [finite, repeated] {
            assert_eq!(bytes.last(), Some(&0x3b));
            assert_eq!(
                bytes
                    .windows(4)
                    .filter(|s| *s == b"\x21\xf9\x04\x04")
                    .count(),
                2
            );
        }
    }
}
