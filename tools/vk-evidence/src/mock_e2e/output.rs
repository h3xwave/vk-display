use super::*;

fn local_minutes() -> Result<u32> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetLocalTime};
        let mut t = SYSTEMTIME::default();
        // SAFETY: GetLocalTime fills a fully sized, initialized SYSTEMTIME.
        unsafe {
            GetLocalTime(&mut t);
        }
        Ok(u32::from(t.wHour) * 60 + u32::from(t.wMinute))
    }
    #[cfg(target_os = "linux")]
    {
        let mut time = std::mem::MaybeUninit::<libc::tm>::uninit();
        // SAFETY: output is read only on a successful localtime_r conversion.
        let t = unsafe {
            let now = libc::time(std::ptr::null_mut());
            ensure!(
                !libc::localtime_r(&now, time.as_mut_ptr()).is_null(),
                "local clock unavailable"
            );
            time.assume_init()
        };
        Ok((t.tm_hour * 60 + t.tm_min).try_into()?)
    }
}

fn night_mode(minutes: u32) -> Value {
    let begin = (minutes + 22 * 60) % (24 * 60);
    let end = (minutes + 2 * 60) % (24 * 60);
    json!({"enabled":true,"start_hour":begin/60,"start_minute":begin%60,
        "end_hour":end/60,"end_minute":end%60,"brightness_pct":50})
}

impl Trial<'_> {
    fn show_banner(&self, text: &str) -> Result<bool> {
        let state = self.state()?;
        Ok(self
            .ctl
            .request(json!({"op":"show_banner","instance":state["instance"],
            "base":state["revision"],"text":text}))?["ok"]
            == true)
    }

    fn wait_banner(&self, color: Rgb, equal: bool) -> Result<()> {
        until(5.0, 50, || {
            Ok(((self.snap()?.pixel(560, 315) == color) == equal).then_some(()))
        })
    }

    fn banner(&self, start: &Picture) -> Result<()> {
        let before = self.state()?;
        let baseline = start.pixel(560, 315);
        let receipt = self.p.daemon_cli(&["banner", "Local build finished"])?;
        let reply: Value = serde_json::from_slice(&receipt)?;
        ensure!(
            reply["ok"] == true
                && reply.get("state") == Some(&Value::Null)
                && reply.get("frame_id") == Some(&Value::Null)
        );
        ensure!(!std::str::from_utf8(&receipt)?.contains("Local build finished"));
        let capsule = [18, 28, 47];
        self.wait_banner(capsule, true)?;
        let stale = before["revision"]
            .as_u64()
            .and_then(|n| n.checked_sub(1))
            .context("no previous revision")?;
        ensure!(
            self.ctl
                .request(json!({"op":"show_banner","instance":before["instance"],
            "base":stale,"text":"stale request"}))?["ok"]
                == false
        );
        self.wait_banner(baseline, true)?;
        ensure!(self.state()?["revision"] == before["revision"]);
        ensure!(self.show_banner("Active during pause")?);
        self.wait_banner(capsule, true)?;
        self.action("pause")?;
        ensure!(!self.show_banner("paused request")?);
        ensure!(
            self.output()?.pixel(560, 315) == capsule,
            "pause must preserve the frozen banner"
        );
        self.action("resume")?;
        self.wait_banner(baseline, true)?;
        ensure!(self.show_banner("Active before black")?);
        self.wait_banner(capsule, true)?;
        self.advanced(&self.action("black")?)?;
        ensure!(!self.show_banner("manual black request")? && self.output()?.black());
        self.action("resume")?;
        self.wait_banner(baseline, true)?;
        ensure!(self.state()?["revision"] == before["revision"]);
        println!(
            "local ctl banner affects the live frame, expires without edits, and never replays: PASS"
        );
        Ok(())
    }

    fn signal_session(&self, locked: bool) -> Result<()> {
        self.ctl
            .accepted(json!({"op":"simulate_session_lock","locked":locked}))?;
        self.wait(|s| s["session_lock"]["blanked"] == locked)?;
        Ok(())
    }

    fn lock_policy(&self, config: &Value, colored: &Value, night: &Picture) -> Result<()> {
        let state = self.state()?;
        ensure!(
            state["session_lock"]["state"] == "unknown"
                && state["session_lock"]["blanked"] == false
        );
        let baseline = night.pixel(560, 315);
        ensure!(self.show_banner("Active before unknown lock policy")?);
        self.wait_banner(baseline, false)?;
        let mut locked = colored.clone();
        locked["display"]["blank_on_lock"] = true.into();
        self.ctl.edit(&self.state()?, &locked)?;
        self.wait(|s| s["persisted"] == true && s["session_lock"]["blanked"] == true)?;
        ensure!(self.state()?["session_lock"]["state"] == "unknown" && self.output()?.black());
        ensure!(!self.show_banner("unconfirmed session request")?);
        let pending = self.state()?;
        self.signal_session(false)?;
        self.advanced(&pending)?;
        ensure!(self.snap()?.pixel(0, 0) == [100, 78, 53]);
        ensure!(
            self.snap()?.pixel(560, 315) == baseline,
            "unknown-session banner replayed"
        );
        ensure!(self.show_banner("Active before confirmed lock")?);
        self.wait_banner(baseline, false)?;
        let file = fs::read(&self.p.cfg)?;
        let prior = self.state()?;
        self.signal_session(true)?;
        self.advanced(&prior)?;
        ensure!(self.output()?.black() && !self.show_banner("locked session request")?);
        let automatic = self.state()?;
        ensure!(automatic["black"] == false && automatic["paused"] == false);
        self.unchanged(&automatic, 250)?;
        self.signal_session(false)?;
        self.advanced(&automatic)?;
        ensure!(self.snap()?.pixel(0, 0) == [100, 78, 53]);
        ensure!(
            self.snap()?.pixel(560, 315) == baseline,
            "locked banner replayed"
        );
        ensure!(fs::read(&self.p.cfg)? == file && self.state()?["revision"] == prior["revision"]);

        ensure!(
            self.action("pause")?["paused"] == true && self.output()?.pixel(0, 0) == [100, 78, 53]
        );
        let prior = self.state()?;
        self.signal_session(true)?;
        self.advanced(&prior)?;
        ensure!(self.output()?.black());
        self.signal_session(false)?;
        let paused = self.state()?;
        ensure!(paused["paused"] == true && paused["black"] == false && self.output()?.black());
        let (resume, pause) = self.ctl.queued("resume", "pause")?;
        for result in [resume, pause] {
            ensure!(
                result["ok"] == true
                    && result["state"]["paused"] == true
                    && frame(&result["state"])? == frame(&paused)?
            );
        }
        ensure!(self.output()?.black() && frame(&self.state()?)? == frame(&paused)?);
        let resume = self.action("resume")?;
        ensure!(resume["paused"] == true);
        let fresh = self.advanced(&resume)?;
        ensure!(fresh["paused"] == false && frame(&fresh)? == frame(&resume)? + 1);
        ensure!(self.output()?.pixel(0, 0) == [100, 78, 53]);

        // A contrast curve can lift source black. An explicit blackout must bypass it.
        self.advanced(&self.action("black")?)?;
        ensure!(self.snap()?.black() && self.state()?["black"] == true);
        self.signal_session(true)?;
        self.ctl.edit(&self.state()?, config)?;
        let state = self.wait(|s| s["session_lock"]["blanked"] == false)?;
        ensure!(state["session_lock"]["state"] == "locked" && state["black"] == true);
        ensure!(self.output()?.black());
        self.advanced(&self.action("resume")?)?;
        let neutral = self.snap()?;
        ensure!(neutral.pixel(0, 0) == GRADIENT[1] && neutral.pixel(959, 0) == GRADIENT[0]);
        println!(
            "color/night output and opt-in session masking preserve orientation, manual controls and clear black: PASS"
        );
        Ok(())
    }

    fn suspend(&self, suspended: bool, masked: bool) -> Result<()> {
        self.ctl
            .accepted(json!({"op":"simulate_system_sleep","suspended":suspended}))?;
        self.wait(|s| s["sleep_blanked"] == masked)?;
        Ok(())
    }

    fn sleep_mask(&self) -> Result<()> {
        ensure!(self.state()?["config"]["display"]["blank_on_sleep"] != true);
        self.suspend(true, false)?;
        ensure!(self.output()?.pixel(0, 0) == GRADIENT[1]);
        self.suspend(false, false)?;
        self.ctl
            .accepted(json!({"op":"simulate_session_lock","locked":false}))?;
        let original = self.wait(|s| s["session_lock"]["state"] == "unlocked")?;
        let mut config = original["config"].clone();
        config["display"]["blank_on_sleep"] = true.into();
        config["display"]["blank_on_lock"] = true.into();
        self.ctl.edit(&original, &config)?;
        let persisted = self.wait(|s| s["persisted"] == true)?;
        let saved = fs::read(&self.p.cfg)?;
        self.suspend(true, true)?;
        let state = self.state()?;
        ensure!(state["black"] == false && state["paused"] == false && self.output()?.black());
        ensure!(!self.show_banner("simulated sleep must reject a banner")?);
        let stopped = self.state()?;
        self.unchanged(&stopped, 250)?;
        self.signal_session(true)?;
        self.suspend(false, false)?;
        let locked = self.state()?;
        ensure!(locked["session_lock"]["blanked"] == true && frame(&locked)? == frame(&stopped)?);
        ensure!(self.output()?.black());
        self.signal_session(false)?;
        self.advanced(&stopped)?;
        ensure!(self.output()?.pixel(0, 0) == GRADIENT[1]);
        ensure!(self.action("pause")?["paused"] == true);
        self.suspend(true, true)?;
        ensure!(self.output()?.black());
        self.suspend(false, false)?;
        ensure!(self.state()?["paused"] == true && self.output()?.black());
        self.action("resume")?;
        self.wait(|s| s["paused"] == false)?;
        ensure!(self.output()?.pixel(0, 0) == GRADIENT[1]);
        ensure!(self.action("black")?["black"] == true);
        self.suspend(true, true)?;
        self.suspend(false, false)?;
        let state = self.state()?;
        ensure!(state["black"] == true && state["paused"] == false && self.output()?.black());
        self.action("resume")?;
        ensure!(self.advanced(&state)?["black"] == false);
        ensure!(self.output()?.pixel(0, 0) == GRADIENT[1]);
        ensure!(
            fs::read(&self.p.cfg)? == saved && self.state()?["revision"] == persisted["revision"]
        );
        println!(
            "synthetic sleep masking stays separate from session and manual output controls: PASS"
        );
        Ok(())
    }

    pub(super) fn output_checks(&self, config: &Value) -> Result<Value> {
        let start = self.snap()?;
        ensure!(start.pixel(0, 0) == GRADIENT[1] && start.pixel(959, 0) == GRADIENT[0]);
        self.banner(&start)?;
        let mut colored = config.clone();
        colored["display"]["color"] = json!({"contrast_pct":75,"gamma_pct":150});
        self.apply(&colored)?;
        let corrected = self.snap()?;
        ensure!(
            corrected.pixel(0, 0) == [199, 155, 105] && corrected.pixel(959, 0) == [85, 115, 167]
        );
        ensure!(self.state()?["config"]["display"]["color"] == colored["display"]["color"]);
        let mode = night_mode(local_minutes()?);
        colored["display"]["night_dimming"] = mode.clone();
        self.apply(&colored)?;
        let night = self.snap()?;
        ensure!(night.pixel(0, 0) == [100, 78, 53] && night.pixel(959, 0) == [43, 58, 84]);
        ensure!(self.state()?["config"]["display"]["night_dimming"] == mode);
        self.lock_policy(config, &colored, &night)?;
        self.sleep_mask()?;

        let mut round = config.clone();
        round["background"]["gradient"] = radial();
        self.apply(&round)?;
        let picture = self.snap()?;
        ensure!(picture.pixel(0, 0) == GRADIENT[1]);
        ensure!(
            picture
                .pixel(959, 359)
                .into_iter()
                .zip(GRADIENT[0])
                .all(|(a, b)| a.abs_diff(b) <= 2)
        );
        round["background"]["gradient"]["radius"] = 0.into();
        ensure!(self.ctl.request(update(&self.state()?, &round))?["ok"] == false);
        println!("live linear/radial gradient and invalid geometry rejection: PASS");
        Ok(mode)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn night_window_wraps_both_sides_of_midnight() {
        for time in 0..1440 {
            let setup = night_mode(time);
            let at = |key: &str| setup[key].as_u64().unwrap() as u32;
            let start = at("start_hour") * 60 + at("start_minute");
            let end = at("end_hour") * 60 + at("end_minute");
            assert_eq!((start + 120) % 1440, time);
            assert_eq!((time + 120) % 1440, end);
        }
    }
}
