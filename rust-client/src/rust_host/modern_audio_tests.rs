use super::*;
use crate::animation_assets::{AnimationBackend, AssetError};
use crate::rust_host::{self, scheduler};
use std::sync::Arc;

#[test]
fn audio_stream_stereo_fanout_and_partial_reads() {
    let (lua, ctx, _scheduler) = setup();
    lua.load(r#"
        function wire(s,t)
            local x=Instance.new("Wire",audio)
            x.SourceInstance=s
            x.TargetInstance=t
            assert(x.Connected)
        end
        w=Instance.new("AudioStreamWriter",audio)
        r=Instance.new("AudioStreamReader",audio)
        b=Instance.new("AudioStreamReader",audio)
        w.Layout=Enum.AudioChannelLayout.Stereo
        r.Layout=w.Layout
        b.Layout=w.Layout
        local f=Instance.new("AudioFader",audio)
        f.Volume=0.5
        a=Instance.new("AudioAnalyzer",audio)
        wire(w,r)
        wire(w,f)
        wire(f,b)
        wire(w,a)
        assert(w.SampleFormat==Enum.AudioSampleFormat.Float32 and w.SampleRate==48000)
        local l,h=buffer.create(16),buffer.create(16)
        for i=0,3 do
            buffer.writef32(l,4*i,(i+1)/4)
            buffer.writef32(h,4*i,-(i+1)/8)
        end
        space=w:Space()
        assert(not pcall(function() w:Write({l}) end))
        assert(not pcall(function() w:Write({l,buffer.create(12)}) end))
        assert(w:Write({l,h})==4 and w:Space()==space-4)
    "#).exec().unwrap();
    super::super::step(&lua, &ctx, 4. / 48000.).unwrap();
    lua.load(r#"
        assert(w:Space()==space)
        local l,h=buffer.create(20),buffer.create(20)
        buffer.writef32(l,16,99)
        assert(r:Peek({l,h})==4 and r:Peek({l,h})==4)
        assert(not pcall(function() r:Read({l,buffer.create(2)}) end))
        assert(r:Read({l,h})==4 and r:Read({l,h})==0)
        assert(buffer.readf32(l,16)==99)
        for i=0,3 do
            assert(buffer.readf32(l,i*4)==(i+1)/4)
            assert(buffer.readf32(h,i*4)==-(i+1)/8)
        end
        assert(b:Read({buffer.create(4),buffer.create(4)})==1)
        assert(b:Read({l,h})==3)
        assert(buffer.readf32(l,0)==0.25 and buffer.readf32(h,8)==-0.25)
        assert(a.PeakLevel>0)
        local big=buffer.create(4*(space+1))
        assert(w:Write({big,big})==space and w:Write({l,h})==0)
        w.Layout=Enum.AudioChannelLayout.Mono
        assert(w:Space()==space)
    "#).exec().unwrap();
}

#[test]
fn audio_stream_recorder_observes_layout_before_draining() {
    let (lua, ctx, _scheduler) = setup();
    lua.load(r#"
        w=Instance.new("AudioStreamWriter",audio)
        rec=Instance.new("AudioRecorder",audio)
        local x=Instance.new("Wire",audio)
        x.SourceInstance=w
        x.TargetInstance=rec
        rec:RecordAsync()
        buf=buffer.create(32)
        for i=0,7 do buffer.writef32(buf,4*i,0.5) end
        assert(w:Write({buf})==8)
    "#).exec().unwrap();
    super::super::step(&lua, &ctx, 4. / 48000.).unwrap();
    lua.load("w.Layout=Enum.AudioChannelLayout.Stereo").exec().unwrap();
    super::super::step(&lua, &ctx, 4. / 48000.).unwrap();
    lua.load("assert(w:Write({buf,buffer.create(32)})==8)").exec().unwrap();
    super::super::step(&lua, &ctx, 8. / 48000.).unwrap();
    lua.load("rec:Stop()").exec().unwrap();
    let mut checked = false;
    recording::visit_samples(&lua, |pcm| {
        assert_eq!(&pcm.samples[..4], &[16384; 4]);
        assert_eq!(&pcm.samples[4..8], &[0; 4]);
        assert_eq!(&pcm.samples[8..16], &[8192; 8]);
        checked = true;
    });
    assert!(checked);
}

#[test]
fn audio_stream_player_overflow_keeps_latest_frames() {
    let (lua, ctx, _scheduler) = setup();
    lua.load(r#"
        r=Instance.new("AudioStreamReader",audio)
        local x=Instance.new("Wire",audio)
        x.SourceInstance=p
        x.TargetInstance=r
        p:Play()
    "#).exec().unwrap();
    super::super::step(&lua, &ctx, 1032. / 48000.).unwrap();
    lua.load(r#"
        local dst=buffer.create(8192)
        assert(r:Read({dst})==1024)
        assert(math.abs(buffer.readf32(dst,0)-0.5)<0.001)
    "#).exec().unwrap();
}

fn tone() -> Vec<u8> {
    let samples = 48_000u32;
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((36 + samples * 2).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(48_000u32.to_le_bytes());
    bytes.extend(96_000u32.to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend((samples * 2).to_le_bytes());
    for i in 0..samples {
        let angle = std::f64::consts::TAU * (i % 32) as f64 / 32.;
        bytes.extend(((angle.sin() * 16384.) as i16).to_le_bytes());
    }
    bytes
}
struct Fixture;
impl AnimationBackend for Fixture {
    fn load(&self, _: &str) -> Result<Json, AssetError> {
        Err(AssetError::LocalUnavailable)
    }
    fn content_bytes(&self, reference: &str) -> Result<Vec<u8>, AssetError> {
        if reference == "rbxassetid://1500" {
            Ok(tone())
        } else if reference == "rbxassetid://1501" {
            let mono = tone();
            let mut stereo = mono[..44].to_vec();
            stereo[4..8].copy_from_slice(&192036u32.to_le_bytes());
            stereo[22..24].copy_from_slice(&2u16.to_le_bytes());
            stereo[28..32].copy_from_slice(&192000u32.to_le_bytes());
            stereo[32..34].copy_from_slice(&4u16.to_le_bytes());
            stereo[40..44].copy_from_slice(&192000u32.to_le_bytes());
            for sample in mono[44..].chunks_exact(2) {
                stereo.extend(sample);
                stereo.extend((i16::from_le_bytes([sample[0],sample[1]])/4).to_le_bytes());
            }
            Ok(stereo)
        } else {
            Err(AssetError::LocalUnavailable)
        }
    }
}
fn setup() -> (Lua, WorldRef, scheduler::SchedulerRef) {
    let lua = Lua::new();
    let ctx=Rc::new(RefCell::new(world::World::from_snapshot(&json!({"version":1,"sequence":0,
        "services":{"Workspace":"ws","SoundService":"ss"},"nodes":[
         {"id":"game","name":"game","class_name":"DataModel","parent":null,"properties":{}},
         {"id":"ws","name":"Workspace","class_name":"Workspace","parent":"game","properties":{}},
         {"id":"ss","name":"SoundService","class_name":"SoundService","parent":"game","properties":{}}
    ]}),None).unwrap()));
    let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &scheduler).unwrap();
    rust_host::install_bindings(&lua, &ctx).unwrap();
    lua.set_app_data(Arc::new(Fixture) as Arc<dyn AnimationBackend>);
    lua.load(
        r#"
        audio=game:GetService("SoundService")
        p=Instance.new("AudioPlayer",audio)
        p.Asset="rbxassetid://1500"
        task.spawn(function() samples=p:GetWaveformAsync(NumberRange.new(0,32/48000),32) end)
    "#,
    )
    .exec()
    .unwrap();
    for _ in 0..300 {
        super::super::step(&lua, &ctx, 0.).unwrap();
        pump(&lua, &scheduler);
        if lua.globals().get::<bool>("samples").unwrap() {
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }
    lua.load(
        r#"
        assert(samples and #samples==32)
        assert(math.abs(samples[9]-0.5)<0.001 and math.abs(samples[25]+0.5)<0.001)
        assert(p.IsReady and math.abs(p.TimeLength-1)<0.001)
        assert(not p.IsPlaying and p.TimePosition==0)
    "#,
    )
    .exec()
    .unwrap();
    (lua, ctx, scheduler)
}
fn pump(lua: &Lua, s: &scheduler::SchedulerRef) {
    let report = scheduler::step(
        lua,
        s,
        Instant::now() + Duration::from_millis(100),
        Duration::from_millis(100),
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

#[test]
fn audio_player_refreshes_rewritten_workspace_audio() {
    use crate::rust_host::source_helpers::{install_audio_fixture, rewrite_audio_fixture};
    let (lua, ctx, scheduler) = setup();
    install_audio_fixture(&lua, tone());
    lua.load(r#"
        uri="rbxasset://workspace/tone.wav"
        cp=game:GetService("ContentProvider")
        states=Enum.AssetFetchStatus
        clip=Instance.new("AudioPlayer",audio)
        changes=""
        clip:GetPropertyChangedSignal("IsReady"):Connect(function()
            changes..=if clip.IsReady then "Y" else "N"
        end)
        clip.Asset=uri
    "#).exec().unwrap();
    let settle = || {
        for _ in 0..300 {
            super::super::step(&lua, &ctx, 0.).unwrap();
            pump(&lua, &scheduler);
            if lua.load("return cp.RequestQueueSize==0").eval::<bool>().unwrap() { return; }
            thread::sleep(Duration::from_millis(2));
        }
        panic!("audio player did not settle")
    };
    settle();
    lua.load("assert(clip.IsReady and clip.TimeLength==1 and changes=='Y',changes)").exec().unwrap();
    rewrite_audio_fixture(&lua, "tone.wav", vec![1]);
    lua.load("assert(cp:GetAssetFetchStatus(uri)~=states.Success)").exec().unwrap();
    settle();
    lua.load(r#"
        assert(not clip.IsReady and clip.TimeLength==0 and changes=="YN",changes)
        assert(cp:GetAssetFetchStatus(uri)==states.Failure)
    "#).exec().unwrap();
    rewrite_audio_fixture(&lua, "tone.wav", tone());
    lua.load("other=Instance.new('AudioPlayer',audio); other.Asset=uri; assert(not other.IsReady)").exec().unwrap();
    settle();
    lua.load(r#"
        assert(other.IsReady and clip.IsReady and changes=="YNY",changes)
        assert(cp:GetAssetFetchStatus(uri)==states.Success)
    "#).exec().unwrap();
}

#[test]
fn legacy_sound_failed_loads_release_voice_slots() {
    let (lua, ctx, scheduler) = setup();
    lua.load(r#"
        bad="rbxassetid://1599"
        provider=game:GetService("ContentProvider")
        for i=1,512 do
            local s=Instance.new("Sound",audio)
            s.SoundId=bad
            s:Play()
            first=first or s
        end
    "#).exec().unwrap();
    for _ in 0..300 {
        super::super::step(&lua, &ctx, 0.).unwrap();
        pump(&lua, &scheduler);
        if !ensure_store(&lua).sounds.iter().any(|s| s.mixer_pending) { break; }
        thread::sleep(Duration::from_millis(2));
    }
    super::super::step(&lua, &ctx, 0.).unwrap();
    lua.load(r#"
        assert(provider:GetAssetFetchStatus(bad)==Enum.AssetFetchStatus.Failure)
        good=Instance.new("Sound",audio)
        good.SoundId="rbxassetid://1500"
        good:Play()
        first:Resume()
        assert(not first.IsLoaded and not first.IsPlaying)
        assert(provider:GetAssetFetchStatus(bad)==Enum.AssetFetchStatus.Failure)
    "#).exec().unwrap();
    super::super::step(&lua, &ctx, 0.).unwrap();
    lua.load("assert(good.IsLoaded and good.IsPlaying)").exec().unwrap();
    assert_eq!(ensure_store(&lua).sounds.len(), 1);
}

#[test]
fn legacy_sound_loaded_without_playback() {
    let (lua, ctx, scheduler) = setup();
    lua.load(r#"
        a=Instance.new("Sound",audio)
        a.SoundId="rbxassetid://1501"
        task.spawn(function() a.Loaded:Wait(); done=true end)
        b=Instance.new("Sound",audio)
        count=0
        b.Loaded:Connect(function() count+=1 end)
        b.SoundId="rbxassetid://1501"
        c=Instance.new("Sound",audio)
        c:GetPropertyChangedSignal("IsLoaded"):Once(function() ready=c.IsLoaded end)
        c.AudioContent=Content.fromUri("rbxassetid://1501")
        d=Instance.new("Sound",audio)
        d.SoundId="rbxassetid://1501"
        d:GetPropertyChangedSignal("TimeLength"):Once(function() duration=d.TimeLength end)
        a.Played:Connect(function() played=true end)
        b.Played:Connect(function() played=true end)
    "#).exec().unwrap();
    for _ in 0..300 {
        super::super::step(&lua, &ctx, 0.).unwrap();
        pump(&lua, &scheduler);
        if lua.load("return done and count==1 and ready and duration==1").eval::<bool>().unwrap() { break; }
        thread::sleep(Duration::from_millis(2));
    }
    lua.load(r#"
        assert(done and count==1, tostring(done)..":"..count)
        assert(ready and duration==1, tostring(ready)..":"..tostring(duration))
        assert(not played and not a.IsPlaying and not b.IsPlaying)
        assert(a.IsLoaded and b.IsLoaded and a.TimeLength==1 and b.TimeLength==1)
    "#).exec().unwrap();
}

#[test]
fn legacy_asset_duration_drives_loaded_played_and_ended() {
    let (lua, ctx, scheduler) = setup();
    lua.load(r#"
        s=Instance.new("Sound",audio)
        s.SoundId="rbxassetid://1501"
        seen=""
        s.Loaded:Connect(function() seen..="L" end)
        s.Played:Connect(function() seen..="P" end)
        s.Ended:Connect(function() seen..="E" end)
        s:Play()
        assert(not s.IsPlaying and not s.IsLoaded)
        cancelled=Instance.new("Sound",audio)
        cancelled.SoundId=s.SoundId
        cancelled:Play()
        cancelled:Stop()
        replaced=Instance.new("Sound",audio)
        replaced.SoundId=s.SoundId
        replaced:Play()
        replaced.SoundId=""
    "#).exec().unwrap();
    for _ in 0..300 {
        super::super::step(&lua, &ctx, 0.).unwrap();
        pump(&lua, &scheduler);
        if lua.load("return s.IsLoaded").eval::<bool>().unwrap() { break; }
        thread::sleep(Duration::from_millis(2));
    }
    lua.load(r#"
        assert(s.IsLoaded and s.IsPlaying and s.TimeLength==1)
        assert(cancelled.IsLoaded and not cancelled.IsPlaying)
        assert(not replaced.IsLoaded and not replaced.IsPlaying and replaced.TimeLength==0)
        assert(seen=="LP",seen)
    "#).exec().unwrap();
    super::super::step(&lua, &ctx, 1.1).unwrap();
    pump(&lua, &scheduler);
    lua.load(r#"
        assert(not s.IsPlaying and s.TimePosition==0 and s.TimeLength==1)
        assert(seen=="LPE",seen)
        assert(game:GetService("ContentProvider"):GetAssetFetchStatus(s.SoundId)==Enum.AssetFetchStatus.Success)
    "#).exec().unwrap();
}

#[test]
fn legacy_meters_share_one_buffer_until_last_voice_stops() {
    let (lua, ctx, _) = setup();
    lua.load("p:Destroy()").exec().unwrap();
    super::super::step(&lua, &ctx, 0.).unwrap();
    assert!(ensure_store(&lua).mixer.is_none());
    lua.load(r#"
        function voice()
            local s=Instance.new("Sound",audio)
            s.SoundId="rbxassetid://1500"
            s:Play()
            s.TimePosition=.25
            return s
        end
        a,b=voice(),voice()
    "#).exec().unwrap();
    for _ in 0..300 {
        super::super::step(&lua, &ctx, 0.).unwrap();
        let (a,b) = lua.load("return a.PlaybackLoudness,b.PlaybackLoudness").eval::<(f64,f64)>().unwrap();
        if a > 0. && b > 0. { break; }
        thread::sleep(Duration::from_millis(2));
    }
    lua.load("assert(a.PlaybackLoudness>350 and a.PlaybackLoudness==b.PlaybackLoudness)").exec().unwrap();
    let bytes = super::super::sound_bytes(&lua);
    assert!((96000..110000).contains(&bytes), "two meters: {bytes} bytes");
    lua.load("a:Stop()").exec().unwrap();
    super::super::step(&lua, &ctx, 0.).unwrap();
    lua.load("assert(b.PlaybackLoudness>350); b:Stop()").exec().unwrap();
    super::super::step(&lua, &ctx, 0.).unwrap();
    assert!(ensure_store(&lua).mixer.is_none());
}

#[test]
fn legacy_sound_loudness_tracks_real_audio_and_releases_samples() {
    let (lua, ctx, _) = setup();
    lua.load(r#"
        sound=Instance.new("Sound",audio)
        sound.SoundId="rbxassetid://1500"
        assert(sound.PlaybackLoudness==0)
        sound:Play()
        sound.TimePosition=.25
    "#).exec().unwrap();
    super::super::step(&lua, &ctx, 0.).unwrap();
    let baseline = super::super::sound_bytes(&lua);
    let mut level = 0.;
    for _ in 0..300 {
        level = lua.load("return sound.PlaybackLoudness").eval::<f64>().unwrap();
        if level > 0. { break; }
        thread::sleep(Duration::from_millis(2));
    }
    assert!((352.0..355.0).contains(&level), "half-scale sine: {level}");
    let extra = super::super::sound_bytes(&lua).saturating_sub(baseline);
    assert_eq!(extra, std::mem::size_of::<SoundMeter>());
    lua.load(r#"
        sound:Pause()
        assert(sound.PlaybackLoudness==0)
        sound:Resume()
        assert(sound.PlaybackLoudness>350)
        sound.PlaybackRegion=NumberRange.new(.25,.5)
        sound.PlaybackRegionsEnabled=true
        assert(sound.PlaybackLoudness==0,"trimmed intro leaked into meter")
        sound.LoopRegion=NumberRange.new(.25,.265625)
        sound.Looped=true
    "#).exec().unwrap();
    super::super::step(&lua, &ctx, 0.015625).unwrap();
    lua.load(r#"
        assert(sound.TimePosition==.25)
        assert(sound.PlaybackLoudness>350,"missing previous loop at seam")
        assert(not pcall(function() sound.PlaybackLoudness=100 end))
        sound:Stop()
        assert(sound.PlaybackLoudness==0)
    "#).exec().unwrap();
    super::super::step(&lua, &ctx, 0.).unwrap();
    assert!(super::super::sound_bytes(&lua) <= baseline);
}

#[test]
fn luau_transport_regions_cancel_and_asset_replacement() {
    let (lua, ctx, s) = setup();
    lua.load(
        r#"
        local now=audio:GetMixerTime()
        local early=p:Play(now+0.05)
        assert(p.IsPlaying and p:Cancel(early) and not p:Cancel(early) and not p.IsPlaying)
        first=p:Play(now+0.20)
        last=p:Stop(now+0.80)
        assert(first~=last and type(first)=="number")
        assert(not p:Cancel() and not pcall(p.Play,p,math.huge))
    "#,
    )
    .exec()
    .unwrap();
    super::super::step(&lua, &ctx, 1.).unwrap();
    lua.load(
        r#"
        assert(not p.IsPlaying and math.abs(p.TimePosition-0.6)<0.00001,tostring(p.TimePosition))
        assert(not p:Cancel(last) and audio:GetMixerTime()==1)
        p.PlaybackRegion=NumberRange.new(0.2,0.9)
        p.LoopRegion=NumberRange.new(0.3,0.5)
        p.TimePosition=0
        p.Looping=true
        loops,ended=0,0
        p.Looped:Connect(function() loops+=1 end)
        p.Ended:Connect(function() ended+=1 end)
        p:Play()
    "#,
    )
    .exec()
    .unwrap();
    super::super::step(&lua, &ctx, 0.75).unwrap();
    pump(&lua, &s);
    lua.load("assert(loops==3 and ended==0,tostring(loops));assert(math.abs(p.TimePosition-0.35)<1e-5,tostring(p.TimePosition));p.Looping=false").exec().unwrap();
    super::super::step(&lua, &ctx, 1.).unwrap();
    pump(&lua, &s);
    lua.load(
        r#"
        assert(ended==1 and not p.IsPlaying)
        p.AssetId="rbxassetid://789"
        assert(not p.IsReady and p.TimeLength==0 and p.TimePosition==0)
        assert(p.Asset=="rbxassetid://789")
        assert(not pcall(function() p.IsReady=true end))
    "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn asset_alias_signals_see_coherent_values_and_allow_callback_replacement() {
    let (lua,ctx,scheduler)=setup();
    lua.load(r#"
        counts={Asset=0,AssetId=0,AudioContent=0}
        mismatch=false
        for key in counts do
            p:GetPropertyChangedSignal(key):Connect(function()
                counts[key]+=1
                local expected=if p.Asset=="" then Content.none else Content.fromUri(p.Asset)
                if p.AssetId~=p.Asset or p.AudioContent~=expected then mismatch=true end
            end)
        end
        function check(n)
            assert(not mismatch)
            for key,count in counts do assert(count==n,key..":"..count.." vs "..n) end
        end
        p.AudioContent=Content.none
        assert(p.Asset=="" and p.AssetId=="" and p.AudioContent==Content.none)
    "#).exec().unwrap();
    pump(&lua,&scheduler);
    lua.load(r#"
        check(1)
        p.AssetId="rbxassetid://1500"
    "#).exec().unwrap();
    pump(&lua,&scheduler);
    lua.load(r#"
        check(2)
        p.Asset=p.Asset
        p.AudioContent=p.AudioContent
        p.AssetId=p.AssetId
    "#).exec().unwrap();
    pump(&lua,&scheduler);
    lua.load(r#"
        check(2)
        p:GetPropertyChangedSignal("AudioContent"):Connect(function()
            if p.Asset=="" then p.AssetId="rbxassetid://1500" end
        end)
        p.Asset=""
    "#).exec().unwrap();
    pump(&lua,&scheduler);
    super::super::step(&lua,&ctx,0.).unwrap();
    pump(&lua,&scheduler);
    lua.load("check(4);assert(p.Asset=='rbxassetid://1500')").exec().unwrap();
}

#[test]
fn asset_replacement_notifies_transport_changes_once_across_aliases() {
    let (lua,ctx,scheduler)=setup();
    lua.load(r#"
        keep=Instance.new("AudioPlayer",audio)
        keep.Asset=p.Asset
        assert(keep.IsReady)
        p:Play()
    "#).exec().unwrap();
    super::super::step(&lua,&ctx,0.1).unwrap();
    pump(&lua,&scheduler);
    lua.load(r#"
        seen={}
        for _,key in {"IsReady","IsPlaying","TimeLength","TimePosition"} do
            seen[key]=0
            p:GetPropertyChangedSignal(key):Connect(function() seen[key]+=1 end)
        end
        p.AssetId=""
        assert(not p.IsReady and not p.IsPlaying and p.TimeLength==0 and p.TimePosition==0)
    "#).exec().unwrap();
    pump(&lua,&scheduler);
    lua.load(r#"
        for key,count in seen do assert(count==1,key..":"..count) end
        p.AudioContent=Content.fromUri(keep.Asset)
        assert(p.IsReady and p.TimeLength==1 and not p.IsPlaying)
        p.Asset=keep.Asset
    "#).exec().unwrap();
    pump(&lua,&scheduler);
    lua.load("assert(seen.IsReady==2 and seen.TimeLength==2)").exec().unwrap();
    super::super::step(&lua,&ctx,0.01).unwrap();
    pump(&lua,&scheduler);
    lua.load(r#"
        assert(seen.IsPlaying==1 and seen.TimePosition==1)
        assert(seen.IsReady==2 and seen.TimeLength==2)
    "#).exec().unwrap();
}

#[test]
fn idle_audio_drops_samples_and_the_last_destroyed_player_releases_the_cache() {
    let (lua, ctx, _) = setup();
    let bytes = || lua.load("return stats():GetMemoryUsageMbForTag('Sounds')*1048576")
        .eval::<usize>().unwrap();
    let loaded = bytes();
    assert!(loaded >= 48000 * 2);
    lua.load(
        r#"
        local duplicate=Instance.new("AudioPlayer",audio)
        duplicate.AudioContent=Content.fromUri("rbxassetid://1500")
        assert(duplicate.IsReady and duplicate.Asset==p.Asset and duplicate.AssetId==p.Asset)
        duplicate:Destroy()
    "#,
    )
    .exec()
    .unwrap();
    super::super::step(&lua, &ctx, 6.).unwrap();
    assert!(bytes() > 0 && bytes() < loaded);
    {
        let store = ensure_store(&lua);
        let mixer = store.mixer.as_ref().unwrap();
        assert_eq!(mixer.players.len(), 1);
        assert_eq!(mixer.assets.len(), 1);
        let asset = &mixer.assets["rbxassetid://1500"];
        assert!(asset.duration > 0. && asset.samples.is_none());
    }
    lua.load("p:Destroy()").exec().unwrap();
    super::super::step(&lua, &ctx, 0.01).unwrap();
    assert!(ensure_store(&lua).mixer.is_none());
    assert_eq!(bytes(), 0);
}

#[test]
fn wind_synth_uses_animated_distance_from_spin_axis() {
    let (lua,ctx,_) = setup();
    super::super::step(&lua,&ctx,0.05).unwrap();
    lua.load(r#"
        local part=Instance.new("Part",workspace)
        part.Anchored=true
        part.AssemblyAngularVelocity=Vector3.new(0,10,0)
        local bone=Instance.new("Bone",part)
        local mount=Instance.new("Attachment",bone)
        local w=Instance.new("AudioWindSynthesizer",mount)
        local a=Instance.new("AudioAnalyzer",audio)
        local wire=Instance.new("Wire",audio)
        wire.SourceInstance=w;wire.TargetInstance=a
        workspace.GlobalWind=Vector3.zero
        assert(a.PeakLevel==0)
        bone.Transform=CFrame.new(4,0,0)
        assert(a.PeakLevel>0,"off-axis wind")
        bone.Transform=CFrame.new(0,4,0)
        assert(a.PeakLevel==0,"on-axis wind")
    "#).exec().unwrap();
}

#[test]
fn wind_profiles_follow_relative_air_and_record_at_mixer_time() {
    let (lua,ctx,_) = setup();
    lua.load(r#"
        part=Instance.new("Part",workspace)
        part.Anchored=true
        w=Instance.new("AudioWindSynthesizer",part)
        a=Instance.new("AudioAnalyzer",audio)
        rec=Instance.new("AudioRecorder",audio)
        for _,target in {a,rec} do
            local wire=Instance.new("Wire",audio)
            wire.SourceInstance=w;wire.TargetInstance=target
            assert(wire.Connected)
        end
        workspace.GlobalWind=Vector3.zero
        rec:RecordAsync()
    "#).exec().unwrap();
    super::super::step(&lua,&ctx,0.05).unwrap();
    lua.load(r#"
        assert(a.PeakLevel==0)
        workspace.GlobalWind=Vector3.new(80,0,0)
        local turbulence=a.RmsLevel
        assert(turbulence>.001)
        w.Volume=.5
        assert(math.abs(a.RmsLevel-.5*turbulence)<.00001)
        w.Volume=1
        w.Profile=Enum.WindSoundProfile.Foliage
        assert(a.RmsLevel>0 and a.RmsLevel~=turbulence)
        w.Profile=Enum.WindSoundProfile.Whistle
        assert(a.RmsLevel>0 and a.RmsLevel~=turbulence)
        w.Enabled=false
        assert(a.PeakLevel==0)
        w.Enabled=true
        w.PositionType=Enum.AudioPositionType.Instance
        assert(a.PeakLevel==0)
        w.PositionInstance=part
        assert(a.PeakLevel>0)
    "#).exec().unwrap();
    super::super::step(&lua,&ctx,0.05).unwrap();
    let rms=lua.load(r#"
        rec:Stop()
        local level=a.RmsLevel
        part.AssemblyLinearVelocity=workspace.GlobalWind
        assert(a.PeakLevel==0,"matched airflow")
        workspace.GlobalWind=Vector3.zero
        assert(a.PeakLevel>0,"moving part")
        return level
    "#).eval::<f64>().unwrap();
    let mut checked=false;
    recording::visit_samples(&lua,|pcm| {
        assert!(pcm.samples[..2400].iter().all(|s| *s==0));
        let tail=&pcm.samples[4800-1024..];
        let recorded=(tail.iter().map(|s| (*s as f64 / 32768.).powi(2)).sum::<f64>() / 1024.).sqrt();
        assert!(recorded>0.001 && (recorded-rms).abs()<0.0001);
        checked=true;
    });
    assert!(checked);
}

#[test]
fn stereo_pins_survive_decode_remix_and_live_rewiring() {
    let (lua,ctx,scheduler)=setup();
    lua.load(r#"
        p.Asset="rbxassetid://1501"
        task.spawn(function() stereo=p:GetWaveformAsync(NumberRange.new(0,32/48000),32) end)
    "#).exec().unwrap();
    for _ in 0..300 {
        super::super::step(&lua,&ctx,0.).unwrap();
        pump(&lua,&scheduler);
        if lua.globals().get::<bool>("stereo").unwrap() { break; }
        thread::sleep(Duration::from_millis(2));
    }
    lua.load(r#"
        assert(stereo and math.abs(stereo[9]-.3125)<.001 and p.TimeLength==1)
        function wire(s,t,src,dst)
            local w=Instance.new("Wire",audio)
            w.SourceName=src or "Output";w.TargetName=dst or "Input"
            w.SourceInstance=s;w.TargetInstance=t
            assert(w.Connected)
            return w
        end
        split=Instance.new("AudioChannelSplitter",audio)
        mix=Instance.new("AudioChannelMixer",audio)
        out=Instance.new("AudioChannelSplitter",audio)
        a=Instance.new("AudioAnalyzer",audio)
        rec=Instance.new("AudioRecorder",audio)
        wire(p,split)
        wire(split,mix,"Left","Right")
        wire(split,mix,"Right","Left")
        local f=Instance.new("AudioFader",audio)
        wire(mix,f);wire(f,out)
        w=wire(out,a,"Right")
        r=wire(out,rec,"Left")
        rec:RecordAsync()
        p:Play()
    "#).exec().unwrap();
    super::super::step(&lua,&ctx,0.05).unwrap();
    lua.load(r#"
        function check(v) assert(math.abs(a.PeakLevel-v)<.001,tostring(a.PeakLevel)) end
        check(.5)
        w.SourceName="Output";check(.3125)
        w.SourceName="Left";check(.125)
        out.Layout=Enum.AudioChannelLayout.Mono
        assert(w.Connected);check(0)
        out.Layout=Enum.AudioChannelLayout.Stereo
        mix.Layout=Enum.AudioChannelLayout.Mono;check(0)
        mix.Layout=Enum.AudioChannelLayout.Stereo;check(.125)
        r.SourceName="Right"
    "#).exec().unwrap();
    super::super::step(&lua,&ctx,0.05).unwrap();
    lua.load("rec:Stop()").exec().unwrap();
    let mut checked=false;
    recording::visit_samples(&lua,|pcm| {
        assert_eq!(pcm.samples.len(),4800);
        assert!(pcm.samples[8].abs_diff(4096)<=1);
        assert!(pcm.samples[2408].abs_diff(16384)<=1);
        checked=true;
    });
    assert!(checked);
}

#[test]
fn listener_mixes_spatial_sources_and_rejects_physical_recording() {
    let (lua,ctx,_) = setup();
    lua.load(r#"
        origin=Instance.new("Part",workspace)
        ear=Instance.new("Part",workspace)
        origin.Anchored=true;ear.Anchored=true
        origin.CFrame=CFrame.new()
        ear.CFrame=CFrame.new(0,0,-8)
        emitter=Instance.new("AudioEmitter",origin)
        listener=Instance.new("AudioListener",ear)
        a=Instance.new("AudioAnalyzer",audio)
        rec=Instance.new("AudioRecorder",audio)
        function wire(s,t)
            local w=Instance.new("Wire",audio)
            w.SourceInstance=s;w.TargetInstance=t
            assert(w.Connected)
            return w
        end
        wire(p,emitter);wire(listener,a);wire(listener,rec)
        wire(listener,emitter)
        rec:RecordAsync()
        p:Play()
    "#).exec().unwrap();
    let tick = || super::super::step(&lua,&ctx,0.05).unwrap();
    tick();
    lua.load(r#"
        function check(expected)
            assert(math.abs(a.PeakLevel-expected)<.001,tostring(a.PeakLevel))
        end
        check(.25)
        ear.CFrame=CFrame.new(0,0,-16)
        check(.125)
    "#).exec().unwrap();
    tick();
    lua.load(r#"
        listener.AudioInteractionGroup="isolated"
        check(0)
    "#).exec().unwrap();
    tick();
    lua.load(r#"
        rec:Stop()
        listener.AudioInteractionGroup=""
        emitter:SetDistanceAttenuation({[0]=1,[32]=0})
        listener:SetAngleAttenuation({[0]=1,[180]=.5})
        check(.125)
        local other=Instance.new("AudioEmitter",origin)
        wire(p,other)
        check(.1875)
        other:Destroy()
        check(.125)
        local mic=Instance.new("AudioDeviceInput",audio)
        wire(mic,emitter)
        assert(not rec:CanRecordAsync())
        assert(rec:GetUnrecordableInstancesAsync()[1]==mic)
        listener.AudioInteractionGroup="isolated"
        assert(rec:CanRecordAsync())
    "#).exec().unwrap();
    let mut checked=false;
    recording::visit_samples(&lua,|pcm| {
        for (i,expected) in [8192,4096,0].into_iter().enumerate() {
            let segment=&pcm.samples[i*2400..(i+1)*2400];
            let peak=segment.iter().map(|x|x.unsigned_abs()).max().unwrap();
            assert!(peak.abs_diff(expected)<=1,"segment {i}: {peak}");
        }
        checked=true;
    });
    assert!(checked);
}

#[test]
fn reverb_delays_reflections_and_decays_after_source_stops() {
    for action in ["p:Stop()", "p:Destroy()"] {
        check_reverb_release(action);
    }
}

fn check_reverb_release(action: &str) {
    let (lua, ctx, _) = setup();
    lua.load(r#"
        room=Instance.new("AudioReverb", audio)
        a=Instance.new("AudioAnalyzer",audio)
        rec=Instance.new("AudioRecorder",audio)
        local function wire(s,t)
            local w=Instance.new("Wire",audio)
            w.SourceInstance=s;w.TargetInstance=t
            assert(w.Connected)
        end
        wire(p,room);wire(room,a);wire(room,rec)
        room.Density=-1;room.DecayTime=30;room.HighCutFrequency=0
        assert(math.abs(room.Density-.1)<.0001 and room.DecayTime==20 and room.HighCutFrequency==20)
        room.Density=1;room.DecayTime=.2;room.HighCutFrequency=20000
        room.EarlyDelayTime=.02;room.LateDelayTime=.04
        room.WetLevel=0;room.DryLevel=-80
        rec:RecordAsync()
        p:Play()
    "#).exec().unwrap();
    super::super::step(&lua,&ctx,0.01).unwrap();
    lua.load("assert(a.PeakLevel<.0001)").exec().unwrap();
    lua.load(action).exec().unwrap();
    super::super::step(&lua,&ctx,0.02).unwrap();
    lua.load("assert(a.PeakLevel>.2)").exec().unwrap();
    super::super::step(&lua,&ctx,0.07).unwrap();
    lua.load("assert(a.PeakLevel>.001)").exec().unwrap();
    let before = recording::history_bytes(&lua);
    assert!(before > 16000);
    super::super::step(&lua,&ctx,0.3).unwrap();
    lua.load("room.Bypass=true;assert(a.PeakLevel==0)").exec().unwrap();
    super::super::step(&lua,&ctx,0.01).unwrap();
    assert!(recording::history_bytes(&lua)<before-16000);
    lua.load("rec:Stop()").exec().unwrap();
    let mut checked=false;
    recording::visit_samples(&lua, |pcm| {
        let peak = |lo,hi| pcm.samples[lo..hi].iter().map(|s|s.unsigned_abs()).max().unwrap();
        assert!(peak(0,960)<=2);
        assert!(peak(960,1440)>7000);
        assert_eq!(peak(1500,2880),0);
        assert!(peak(2880,3360)>3500);
        assert!(peak(3550,4800)>500);
        assert!(peak(16800,19200)<10);
        checked=true;
    });
    assert!(checked);
}

#[test]
fn spectral_pitch_shift_preserves_transport_and_recorded_duration() {
    for (size, pitch, bin) in [("Small",0.5,16),("Medium",1.25,40),("Large",2.,64)] {
        let (lua, ctx, _) = setup();
        lua.globals().set("size",size).unwrap();
        lua.globals().set("ratio",pitch).unwrap();
        lua.globals().set("expected",bin).unwrap();
        lua.load(r#"
            e=Instance.new("AudioPitchShifter",audio)
            a=Instance.new("AudioAnalyzer",audio)
            rec=Instance.new("AudioRecorder",audio)
            local function wire(s,t)
                local w=Instance.new("Wire",audio)
                w.SourceInstance=s;w.TargetInstance=t
                assert(w.Connected)
            end
            wire(p,e);wire(e,a);wire(e,rec)
            e.Pitch=4;assert(e.Pitch==2)
            e.Pitch=0;assert(e.Pitch==.5)
            e.Pitch=ratio
            e.WindowSize=Enum.AudioWindowSize[size]
            rec:RecordAsync()
            p:Play()
        "#).exec().unwrap();
        for dt in [0.043,0.077,0.08] {
            super::super::step(&lua,&ctx,dt).unwrap();
        }
        lua.load(r#"
            rec:Stop()
            assert(math.abs(rec.TimeLength-.2)<.0001)
            assert(math.abs(p.TimePosition-.2)<.0001 and p.PlaybackSpeed==1)
            local function check(bin)
                local spectrum=a:GetSpectrum()
                local max=1
                for i=2,#spectrum do if spectrum[i]>spectrum[max] then max=i end end
                assert(max==bin+1 and spectrum[max]>.25,size..": "..max.." "..spectrum[max])
            end
            check(expected)
            e.Bypass=true;check(32)
            e.Bypass=false;e.Pitch=1;check(32)
        "#).exec().unwrap();
        let mut checked=false;
        recording::visit_samples(&lua, |pcm| {
            assert_eq!(pcm.samples.len(),9600);
            let tail=&pcm.samples[5504..];
            let crossings=tail.windows(2).filter(|p|p[0]<=0 && p[1]>0).count();
            assert!(crossings.abs_diff(bin*4)<=1,"{size}: {crossings}");
            checked=true;
        });
        assert!(checked);
    }
}

#[test]
fn chorus_and_flanger_record_the_same_modulation_as_analyzer() {
    for class in ["AudioChorus", "AudioFlanger"] {
        let (lua, ctx, _) = setup();
        lua.globals().set("effectClass", class).unwrap();
        lua.load(r#"
            e=Instance.new(effectClass,audio)
            a=Instance.new("AudioAnalyzer",audio)
            rec=Instance.new("AudioRecorder",audio)
            local function wire(s,t)
                local w=Instance.new("Wire",audio)
                w.SourceInstance=s;w.TargetInstance=t
                assert(w.Connected)
            end
            wire(p,e);wire(e,a);wire(e,rec)
            e.Depth=-1;e.Mix=2;e.Rate=50
            assert(math.abs(e.Depth-(effectClass=="AudioFlanger" and .01 or 0))<.00001)
            assert(e.Mix==1 and e.Rate==20)
            e.Depth=1;e.Mix=.5;e.Rate=7
            p:Play()
            rec:RecordAsync()
        "#).exec().unwrap();
        for dt in [0.071, 0.048, 0.081] {
            super::super::step(&lua, &ctx, dt).unwrap();
        }
        let rms = lua.load(r#"
            rec:Stop()
            local wet=a.RmsLevel
            e.Mix=0
            assert(math.abs(a.RmsLevel-.5/math.sqrt(2))<.002)
            assert(math.abs(wet-a.RmsLevel)>.01)
            e.Mix=1;e.Bypass=true
            assert(math.abs(a.RmsLevel-.5/math.sqrt(2))<.002)
            return wet
        "#).eval::<f64>().unwrap();
        let mut recorded = None;
        recording::visit_samples(&lua, |pcm| {
            let tail = &pcm.samples[pcm.samples.len()-1024..];
            recorded = Some((tail.iter().map(|s| (*s as f64 / 32768.).powi(2)).sum::<f64>() / 1024.).sqrt());
        });
        assert!((recorded.unwrap()-rms).abs()<0.0001, "{class}: {recorded:?} vs {rms}");
    }
}

#[test]
fn listener_echo_survives_animated_emitter_leaving_and_reentering_range() {
    let (lua, ctx, _) = setup();
    lua.load(r#"
        local host=Instance.new("Part",workspace)
        host.Anchored=true
        bone=Instance.new("Bone",host)
        local emitter=Instance.new("AudioEmitter",bone)
        emitter:SetDistanceAttenuation({[0]=1,[4]=0})
        local listener=Instance.new("AudioListener",host)
        local echo=Instance.new("AudioEcho",audio)
        echo.DelayTime=.05;echo.Feedback=.5;echo.DryLevel=-80;echo.WetLevel=0
        rec=Instance.new("AudioRecorder",audio)
        local function wire(s,t)
            local w=Instance.new("Wire",audio)
            w.SourceInstance=s;w.TargetInstance=t
            assert(w.Connected)
        end
        analyzer=Instance.new("AudioAnalyzer",audio)
        wire(p,emitter);wire(listener,echo);wire(echo,rec);wire(echo,analyzer)
        rec:RecordAsync()
        p:Play()
    "#).exec().unwrap();
    let tick = |expected: f64| {
        super::super::step(&lua, &ctx, 0.05).unwrap();
        let peak = lua.load("return analyzer.PeakLevel").eval::<f64>().unwrap();
        assert!((peak-expected).abs()<0.001, "{peak} vs {expected}");
    };
    tick(0.);
    lua.load("bone.Transform=CFrame.new(8,0,0)").exec().unwrap();
    tick(0.5);
    lua.load("bone.Transform=CFrame.identity;p:Stop()").exec().unwrap();
    tick(0.25);
    lua.load("rec:Stop()").exec().unwrap();
    let mut checked = false;
    recording::visit_samples(&lua, |pcm| {
        assert_eq!(pcm.samples.len(), 7200);
        for (i, expected) in [2, 16384, 8192].into_iter().enumerate() {
            let actual = pcm.samples[i*2400+8];
            assert!(actual.abs_diff(expected)<=2, "segment {i}: {actual} vs {expected}");
        }
        checked = true;
    });
    assert!(checked);
}

#[test]
fn wind_echo_does_not_require_an_audio_player() {
    let (lua, ctx, _) = setup();
    lua.load("p:Destroy()").exec().unwrap();
    super::super::step(&lua, &ctx, 0.01).unwrap();
    assert!(ensure_store(&lua).mixer.is_none());
    lua.load(r#"
        workspace.GlobalWind=Vector3.new(80,0,0)
        wind=Instance.new("AudioWindSynthesizer",Instance.new("Part",workspace))
        local echo=Instance.new("AudioEcho",audio)
        echo.DelayTime=.05;echo.Feedback=0;echo.DryLevel=-80;echo.WetLevel=0
        meter=Instance.new("AudioAnalyzer",audio)
        for _,pair in {{wind,echo},{echo,meter}} do
            local wire=Instance.new("Wire",audio)
            wire.SourceInstance=pair[1];wire.TargetInstance=pair[2]
            assert(wire.Connected)
        end
    "#).exec().unwrap();
    super::super::step(&lua, &ctx, 0.01).unwrap();
    lua.load("assert(meter.PeakLevel<.0001);wind.Enabled=false").exec().unwrap();
    super::super::step(&lua, &ctx, 0.05).unwrap();
    lua.load("assert(meter.PeakLevel>.001);meter:Destroy()").exec().unwrap();
    super::super::step(&lua, &ctx, 0.01).unwrap();
    assert!(ensure_store(&lua).mixer.is_none());
}

#[test]
fn echo_outlives_last_player_without_retaining_source_assets() {
    let (lua,ctx,_) = setup();
    lua.load(r#"
        local echo=Instance.new("AudioEcho",audio)
        echo.DelayTime=.05;echo.Feedback=.5;echo.DryLevel=-80;echo.WetLevel=0
        meter=Instance.new("AudioAnalyzer",audio)
        for _,pair in {{p,echo},{echo,meter}} do
            local wire=Instance.new("Wire",audio)
            wire.SourceInstance=pair[1];wire.TargetInstance=pair[2]
            assert(wire.Connected)
        end
        p:Play()
    "#).exec().unwrap();
    super::super::step(&lua,&ctx,0.01).unwrap();
    lua.load("assert(meter.PeakLevel<.0001);p:Destroy()").exec().unwrap();
    for expected in [0.5,0.25,0.125] {
        super::super::step(&lua,&ctx,0.05).unwrap();
        let peak=lua.load("return meter.PeakLevel").eval::<f64>().unwrap();
        assert!((peak-expected).abs()<0.001, "{peak} vs {expected}");
        let store=ensure_store(&lua);
        let mixer=store.mixer.as_ref().unwrap();
        assert!(mixer.assets.is_empty() && mixer.players.is_empty());
    }
    super::super::step(&lua,&ctx,0.11).unwrap();
    assert!(ensure_store(&lua).mixer.is_none());
}

#[test]
fn alternating_analyzers_keep_independent_echo_tails() {
    let (lua, ctx, _) = setup();
    lua.load(r#"
        local function wire(s,t)
            local w=Instance.new("Wire",audio)
            w.SourceInstance=s;w.TargetInstance=t
            assert(w.Connected)
        end
        function listen(wet)
            local echo=Instance.new("AudioEcho",audio)
            echo.DelayTime=.05;echo.Feedback=.5;echo.DryLevel=-80;echo.WetLevel=wet
            local meter=Instance.new("AudioAnalyzer",audio)
            wire(p,echo);wire(echo,meter)
            return meter
        end
        a=listen(0)
        b=listen(-6)
        direct=Instance.new("AudioAnalyzer",audio)
        wire(p,direct)
        p:Play()
    "#).exec().unwrap();
    super::super::step(&lua,&ctx,0.01).unwrap();
    lua.load("assert(a.PeakLevel<.0001 and b.PeakLevel<.0001);p:Stop()").exec().unwrap();
    for expected in [0.5, 0.25, 0.125] {
        super::super::step(&lua,&ctx,0.05).unwrap();
        let (a,b,direct,again) = lua.load("return a.PeakLevel,b.PeakLevel,direct.PeakLevel,a.PeakLevel")
            .eval::<(f64,f64,f64,f64)>().unwrap();
        assert!((a-expected).abs()<0.001, "{a} vs {expected}");
        assert!((b-expected*10f64.powf(-0.3)).abs()<0.001, "{b}");
        assert_eq!(direct,0.);
        assert_eq!(again,a);
    }
    let count = || ensure_store(&lua).mixer.as_ref().unwrap().dynamics.len();
    assert_eq!(count(), 2);
    lua.load("a:Destroy()").exec().unwrap();
    super::super::step(&lua,&ctx,0.01).unwrap();
    assert_eq!(count(), 1);
    super::super::step(&lua,&ctx,0.11).unwrap();
    assert_eq!(count(), 0);
    lua.load(r#"
        for i=1,24 do
            local meter=listen(0)
            assert(meter.PeakLevel==0)
        end
    "#).exec().unwrap();
    assert_eq!(count(), 16);
    lua.load(r#"
        for i=1,4 do
            local meter=listen(0)
            local echo=meter:GetConnectedWires("Input")[1].SourceInstance
            echo.DelayTime=5
            assert(meter.PeakLevel==0)
        end
    "#).exec().unwrap();
    assert!((1..=2).contains(&count()));
}

#[test]
fn echo_repeats_after_stop_and_releases_recording_history() {
    let (lua, ctx, _) = setup();
    lua.load(r#"
        e=Instance.new("AudioEcho",audio)
        a=Instance.new("AudioAnalyzer",audio)
        rec=Instance.new("AudioRecorder",audio)
        local function wire(s,t)
            local w=Instance.new("Wire",audio)
            w.SourceInstance=s;w.TargetInstance=t
            assert(w.Connected)
        end
        wire(p,e);wire(e,a);wire(e,rec)
        e.DelayTime=9;e.Feedback=4;e.DryLevel=-100;e.WetLevel=20
        assert(e.DelayTime==5 and e.Feedback==1 and e.DryLevel==-80 and e.WetLevel==10)
        e.DelayTime=.05;e.Feedback=.5;e.WetLevel=0
        rec:RecordAsync()
        p:Play()
    "#).exec().unwrap();
    super::super::step(&lua, &ctx, 0.01).unwrap();
    lua.load("assert(a.PeakLevel<.0001);p:Stop()").exec().unwrap();
    for expected in [0.5, 0.25, 0.125] {
        super::super::step(&lua, &ctx, 0.05).unwrap();
        let peak = lua.load("return a.PeakLevel").eval::<f64>().unwrap();
        assert!((peak-expected).abs()<0.001, "{peak}");
    }
    assert!(recording::history_bytes(&lua)>=2400*4);
    lua.load("rec:Stop();e.Bypass=true;assert(a.PeakLevel==0)").exec().unwrap();
    assert_eq!(recording::history_bytes(&lua),0);
    let mut checked=false;
    recording::visit_samples(&lua, |pcm| {
        assert_eq!(pcm.samples.len(),7680);
        for (i, expected) in [2,16384,8192,4096].into_iter().enumerate() {
            let start=i*2400;
            assert!(pcm.samples[start+8].abs_diff(expected)<=2);
            if i<3 {assert!(pcm.samples[start+480..start+2400].iter().all(|x| *x==0));}
        }
        checked=true;
    });
    assert!(checked);
}

#[test]
fn compressor_detects_sidechain_without_mixing_it_into_output() {
    let (lua, ctx, _) = setup();
    lua.load(r#"
        c=Instance.new("AudioCompressor",audio)
        a=Instance.new("AudioAnalyzer",audio)
        rec=Instance.new("AudioRecorder",audio)
        main=Instance.new("AudioFader",audio)
        side=Instance.new("AudioFader",audio)
        main.Volume=.1
        function wire(s,t,pin)
            local w=Instance.new("Wire",audio)
            if pin then w.TargetName=pin end
            w.SourceInstance=s;w.TargetInstance=t
            assert(w.Connected)
            return w
        end
        wire(p,main);wire(main,c)
        wire(p,side);sc=wire(side,c,"Sidechain")
        wire(c,rec);wire(c,a)
        c.Ratio=60;c.Attack=1;c.Release=10;c.MakeupGain=36;c.Threshold=-90
        assert(c.Ratio==50 and c.Attack==.5 and c.Release==5 and c.MakeupGain==30 and c.Threshold==-60)
        c.Ratio=2;c.Threshold=-20;c.Attack=.001;c.Release=.01;c.MakeupGain=0
        p:Play()
        rec:RecordAsync()
    "#).exec().unwrap();
    super::super::step(&lua, &ctx, 0.1).unwrap();
    lua.load(r#"
        rec:Stop()
        local function check(peak)
            assert(math.abs(a.PeakLevel-peak)<.001,tostring(a.PeakLevel).." vs "..peak)
        end
        check(.05*math.sqrt(.1/.5))
        main.Volume=0
        check(0)
        main.Volume=1
        side.Volume=0
        check(.5)
        sc:Destroy()
        check(.5*math.sqrt(.1/.5))
        c.Ratio=1;c.MakeupGain=-6
        check(.5*10^(-6/20))
        c.Bypass=true
        check(.5)
        wire(Instance.new("AudioDeviceInput",audio),c,"Sidechain")
        assert(not rec:CanRecordAsync())
    "#).exec().unwrap();
    let mut checked = false;
    recording::visit_samples(&lua, |pcm| {
        let peak = pcm.samples[2400..].iter().map(|s|s.unsigned_abs()).max().unwrap();
        assert!((730..737).contains(&peak), "{peak}");
        checked = true;
    });
    assert!(checked);
}

#[test]
fn dynamics_retain_gain_across_recording_ticks() {
    let (lua, ctx, _) = setup();
    lua.load(r#"
        gate=Instance.new("AudioGate",audio)
        lim=Instance.new("AudioLimiter",audio)
        a=Instance.new("AudioAnalyzer",audio)
        rec=Instance.new("AudioRecorder",audio)
        local function wire(s,t)
            local w=Instance.new("Wire",audio)
            w.SourceInstance=s;w.TargetInstance=t
            assert(w.Connected)
        end
        for i=1,2 do
            local f=Instance.new("AudioFader",audio)
            f.Volume=.5
            wire(p,f);wire(f,gate)
        end
        wire(gate,lim);wire(lim,a);wire(lim,rec)
        gate.Threshold=NumberRange.new(-90,40)
        assert(gate.Threshold==NumberRange.new(-80,30))
        assert(not pcall(function() gate.Threshold=1 end))
        gate.Threshold=NumberRange.new(-30,-15)
        gate.Attack=.01
        gate.Release=.01
        lim.MaxLevel=-18
        assert(lim.MaxLevel==-12)
        lim.Release=.02
        p.Volume=.2
        p:Play()
        rec:RecordAsync()
    "#).exec().unwrap();
    let tick = || super::super::step(&lua, &ctx, 0.05).unwrap();
    tick();
    lua.load("assert(a.PeakLevel==0);p.Volume=1").exec().unwrap();
    tick();
    lua.load(r#"
        assert(math.abs(a.PeakLevel-10^(-12/20))<.001)
        lim.Bypass=true
        assert(math.abs(a.PeakLevel-.5)<.001)
        lim.Bypass=false
        p.Volume=.2
    "#).exec().unwrap();
    tick();
    lua.load("assert(math.abs(a.PeakLevel-.1)<.001);p.Volume=.02").exec().unwrap();
    tick();
    lua.load("assert(a.PeakLevel==0);p.Volume=.2").exec().unwrap();
    tick();
    lua.load("rec:Stop();gate.Bypass=true;assert(math.abs(a.PeakLevel-.1)<.001)").exec().unwrap();
    let mut checked = false;
    recording::visit_samples(&lua, |pcm| {
        let peak = |i| pcm.samples[i..i+32].iter().map(|v|v.unsigned_abs()).max().unwrap();
        assert_eq!(peak(2200),0);
        assert!(peak(2400)<1500);
        assert!((8200..8250).contains(&peak(4600)));
        assert!((1500..1900).contains(&peak(4800)));
        assert!((3250..3300).contains(&peak(7000)));
        assert!(peak(7200)>300);
        assert_eq!(peak(9400),0);
        assert_eq!(peak(11800),0);
        checked = true;
    });
    assert!(checked);
}

#[test]
fn distortion_sums_branches_before_clipping_and_respects_downstream_gain() {
    let (lua, ctx, _) = setup();
    lua.load(r#"
        d=Instance.new("AudioDistortion",audio)
        a=Instance.new("AudioAnalyzer",audio)
        rec=Instance.new("AudioRecorder",audio)
        local function wire(s,t)
            local w=Instance.new("Wire",audio)
            w.SourceInstance=s;w.TargetInstance=t
            assert(w.Connected)
        end
        for i=1,2 do
            local f=Instance.new("AudioFader",audio)
            f.Volume=.5
            wire(p,f);wire(f,d)
        end
        local out=Instance.new("AudioFader",audio)
        out.Volume=.5
        wire(d,out);wire(out,a);wire(out,rec)
        d.Level=2
        assert(d.Level==1)
        p:Play()
        rec:RecordAsync()
    "#).exec().unwrap();
    super::super::step(&lua, &ctx, 0.125).unwrap();
    let peak = lua.load(r#"
        rec:Stop()
        local peak=a.PeakLevel
        assert(peak>.49 and peak<.5,tostring(peak))
        assert(a:GetSpectrum()[97]>.03,"missing third harmonic")
        d.Bypass=true
        assert(math.abs(a.PeakLevel-.25)<.001)
        d.Bypass=false
        d.Level=-1
        assert(d.Level==0 and math.abs(a.PeakLevel-.25)<.001)
        return peak
    "#).eval::<f64>().unwrap();
    let mut checked = false;
    recording::visit_samples(&lua, |pcm| {
        for i in (8..pcm.samples.len()).step_by(16) {
            assert!((pcm.samples[i].unsigned_abs() as f64 - peak*32768.).abs()<2.);
        }
        checked = true;
    });
    assert!(checked);
}

#[test]
fn tremolo_uses_one_clock_for_recording_and_analysis() {
    let (lua, ctx, _) = setup();
    lua.load(r#"
        t=Instance.new("AudioTremolo",audio)
        a=Instance.new("AudioAnalyzer",audio)
        rec=Instance.new("AudioRecorder",audio)
        local function wire(s,d)
            local w=Instance.new("Wire",audio)
            w.SourceInstance=s;w.TargetInstance=d
            assert(w.Connected)
        end
        wire(p,t);wire(t,a);wire(t,rec)
        t.Frequency=100
        t.Skew=-5
        t.Square=2
        assert(t.Frequency==20 and t.Skew==-1 and t.Square==1)
        assert(not pcall(function() t.Duty=0/0 end))
        t.Skew=0
        t.Frequency=5
        rec:RecordAsync()
        p:Play()
    "#).exec().unwrap();
    super::super::step(&lua, &ctx, 0.047).unwrap();
    lua.load("assert(a.PeakLevel>.49)").exec().unwrap();
    super::super::step(&lua, &ctx, 0.053).unwrap();
    lua.load(r#"
        assert(a.PeakLevel==0)
        t.Depth=.5
        assert(math.abs(a.PeakLevel-.25)<.001)
        t.Depth=1
        t.Bypass=true
        assert(a.PeakLevel>.49)
        t.Bypass=false
        t.Duty=0
        assert(a.PeakLevel>.49)
        t.Duty=.5
    "#).exec().unwrap();
    super::super::step(&lua, &ctx, 0.1).unwrap();
    lua.load(r#"
        rec:Stop()
        assert(a.PeakLevel>.49)
        t.Square=0
        local triangle=a.RmsLevel
        t.Shape=1
        assert(a.RmsLevel>triangle)
        t.Skew=1
        assert(a.RmsLevel<.02)
        t.Skew=-1
        assert(a.RmsLevel>.34)
    "#).exec().unwrap();
    let mut frames = 0;
    recording::visit_samples(&lua, |pcm| {
        frames += pcm.samples.len();
        for (i, sample) in pcm.samples.iter().enumerate() {
            if (2400..7200).contains(&i) {
                assert_eq!(*sample, 0, "frame {i}");
            } else if i % 32 == 8 {
                assert!(sample.unsigned_abs() > 16000, "frame {i}");
            }
        }
    });
    assert_eq!(frames, 9600);
}

#[test]
fn equalizer_routes_tone_between_bands_and_records_relative_gain() {
    let (lua, ctx, _) = setup();
    lua.load(r#"
        eq=Instance.new("AudioEqualizer",audio)
        a=Instance.new("AudioAnalyzer",audio)
        rec=Instance.new("AudioRecorder",audio)
        local function wire(s,t)
            local w=Instance.new("Wire",audio)
            w.SourceInstance=s;w.TargetInstance=t
            assert(w.Connected)
        end
        wire(p,eq);wire(eq,a);wire(eq,rec)
        p:Play()
    "#).exec().unwrap();
    super::super::step(&lua, &ctx, 0.1).unwrap();
    lua.load(r#"
        local dry=a.RmsLevel
        assert(math.abs(dry-.5/math.sqrt(2))<.002)
        local function check(db)
            local measured=20*math.log10(a.RmsLevel/dry)
            assert(math.abs(measured-db)<.12,tostring(measured))
        end
        eq.MidRange=NumberRange.new(0,25000)
        assert(eq.MidRange==NumberRange.new(200,20000))
        eq.LowGain=-90
        eq.HighGain=11
        assert(eq.LowGain==-80 and eq.HighGain==10)
        assert(not pcall(function() eq.MidRange=500 end))
        assert(not pcall(function() eq.MidGain=0/0 end))
        eq.LowGain,eq.HighGain=0,0
        eq.MidRange=NumberRange.new(200,12000)
        eq.MidGain=-6
        check(-6)
        eq.MidRange=NumberRange.new(6000,12000)
        eq.LowGain=3
        check(3)
        eq.MidRange=NumberRange.new(200,300)
        eq.HighGain=-12
        check(-12)
        eq.Bypass=true
        check(0)
        eq.Bypass=false
        eq.LowGain=-6
        eq.HighGain=-6
        check(-6)
        eq.LowGain=0
        eq.HighGain=0
        eq.MidRange=NumberRange.new(200,12000)
        rec:RecordAsync()
    "#).exec().unwrap();
    super::super::step(&lua, &ctx, 0.125).unwrap();
    lua.load("rec:Stop()").exec().unwrap();
    let mut peak = 0;
    recording::visit_samples(&lua, |pcm| {
        peak = pcm.samples[4096..].iter().map(|s| s.unsigned_abs()).max().unwrap();
    });
    assert!((8100..8300).contains(&peak), "{peak}");
}

#[test]
fn filter_response_reaches_analyzer_and_continuous_recording() {
    let (lua, ctx, _) = setup();
    lua.load(r#"
        filter=Instance.new("AudioFilter",audio)
        filter.Frequency=1500
        filter.FilterType=Enum.AudioFilterType.Lowpass12dB
        a=Instance.new("AudioAnalyzer",audio)
        dry=Instance.new("AudioAnalyzer",audio)
        rec=Instance.new("AudioRecorder",audio)
        local function wire(s,t)
            local w=Instance.new("Wire",audio)
            w.SourceInstance=s;w.TargetInstance=t
            assert(w.Connected)
        end
        wire(p,filter);wire(filter,a);wire(filter,rec);wire(p,dry)
        p:Play()
        rec:RecordAsync()
    "#).exec().unwrap();
    for _ in 0..3 {
        super::super::step(&lua, &ctx, 0.063).unwrap();
    }
    lua.load(r#"
        rec:Stop()
        assert(math.abs(dry.PeakLevel-.5)<.002)
        for _,kind in Enum.AudioFilterType:GetEnumItems() do
            filter.FilterType=kind
            filter.Gain=-6
            local expected=dry.RmsLevel * 10^(filter:GetGainAt(1500)/20)
            assert(math.abs(a.RmsLevel-expected)<.002,kind.Name..": "..a.RmsLevel.." vs "..expected)
        end
        filter.FilterType=Enum.AudioFilterType.Notch
        assert(a.PeakLevel<.002)
        filter.Bypass=true
        assert(math.abs(a.PeakLevel-dry.PeakLevel)<.002)
    "#).exec().unwrap();
    let mut checked = false;
    recording::visit_samples(&lua, |pcm| {
        assert_eq!(pcm.samples.len(), 9072);
        // Once settled, every 32-sample period must match, including
        // across non-period-aligned ticks and the 2048-frame chunk edge.
        for i in 256..pcm.samples.len() {
            assert!(pcm.samples[i].abs_diff(pcm.samples[i-32]) <= 2, "frame {i}");
        }
        let peak = pcm.samples[256..].iter().map(|s| s.unsigned_abs()).max().unwrap();
        assert!((11500..11700).contains(&peak), "{peak}");
        checked = true;
    });
    assert!(checked);
}

#[test]
fn waveform_wires_and_fft_use_real_audio() {
    let (lua, ctx, _) = setup();
    lua.load(
        r#"
        a=Instance.new("AudioAnalyzer",audio)
        f=Instance.new("AudioFader",audio)
        f.Volume=0.5
        function wire(s,t)
            local w=Instance.new("Wire",audio)
            w.SourceInstance=s;w.TargetInstance=t
            assert(w.Connected)
            return w
        end
        w=wire(p,f);wire(f,a)
        p:Play()
    "#,
    )
    .exec()
    .unwrap();
    super::super::step(&lua, &ctx, 0.125).unwrap();
    lua.load(
        r#"
        assert(math.abs(a.PeakLevel-0.25)<0.002,tostring(a.PeakLevel))
        assert(math.abs(a.RmsLevel-0.25/math.sqrt(2))<0.002)
        local spec=a:GetSpectrum()
        assert(#spec==512,tostring(#spec))
        local max=1
        for i=2,#spec do if spec[i]>spec[max] then max=i end end
        assert(max==33,tostring(max))
        spec[max]=0
        assert(a:GetSpectrum()[max]>0.17)
    "#,
    )
    .exec()
    .unwrap();
    let first = ensure_store(&lua)
        .mixer
        .as_ref()
        .unwrap()
        .window
        .clone()
        .unwrap();
    lua.load("assert(a.RmsLevel>0 and a.PeakLevel>0 and #a:GetSpectrum()==512)")
        .exec()
        .unwrap();
    assert!(Rc::ptr_eq(
        &first,
        ensure_store(&lua)
            .mixer
            .as_ref()
            .unwrap()
            .window
            .as_ref()
            .unwrap()
    ));
    lua.load(
        r#"
        f.Volume=0.25
        assert(math.abs(a.PeakLevel-0.125)<0.002)
        p.Volume=0.5
        assert(math.abs(a.PeakLevel-0.0625)<0.002)
        p:Stop()
        assert(a.RmsLevel==0 and a:GetSpectrum()[33]==0)
        p:Play()
        assert(a.PeakLevel>0)
        p.TimePosition=0
        assert(a.PeakLevel==0)
    "#,
    )
    .exec()
    .unwrap();
    super::super::step(&lua, &ctx, 0.125).unwrap();
    assert!(ensure_store(&lua).mixer.as_ref().unwrap().window.is_none());
    lua.load(
        r#"
        assert(a.RmsLevel>0)
        w.SourceInstance=nil
        assert(a.RmsLevel==0)
        w.SourceInstance=p
        assert(a.RmsLevel>0)
        a.SpectrumEnabled=false
        assert(#a:GetSpectrum()==0 and a.RmsLevel>0)
        a.SpectrumEnabled=true
        wire(Instance.new("AudioDeviceInput",audio),a)
        assert(#a:GetSpectrum()==0)
    "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn saturated_decoder_pool_retries_even_if_readiness_is_polled_repeatedly() {
    use std::sync::atomic::{AtomicBool, Ordering};
    struct SlowFixture(Arc<AtomicBool>);
    impl AnimationBackend for SlowFixture {
        fn load(&self, _: &str) -> Result<Json, AssetError> {
            Err(AssetError::LocalUnavailable)
        }
        fn content_bytes(&self, _: &str) -> Result<Vec<u8>, AssetError> {
            for _ in 0..1000 {
                if self.0.load(Ordering::Acquire) {
                    return Ok(tone());
                }
                thread::sleep(Duration::from_millis(2));
            }
            Err(AssetError::LocalUnavailable)
        }
    }
    let (lua, ctx, _) = setup();
    let release = Arc::new(AtomicBool::new(false));
    lua.set_app_data(Arc::new(SlowFixture(release.clone())) as Arc<dyn AnimationBackend>);
    lua.load(
        r#"
        batch={}
        for i=1,9 do
            local item=Instance.new("AudioPlayer",audio)
            item.Asset="rbxassetid://"..i
            batch[i]=item
        end
        for i=1,120 do assert(not batch[9].IsReady) end
    "#,
    )
    .exec()
    .unwrap();
    release.store(true, Ordering::Release);
    {
        let store = ensure_store(&lua);
        let assets = &store.mixer.as_ref().unwrap().assets;
        assert!(assets.values().filter(|a| a.waiting).count() >= 5);
        assert!(assets.values().all(|a| !a.failed));
    }
    for _ in 0..500 {
        super::super::step(&lua, &ctx, 0.).unwrap();
        if ensure_store(&lua)
            .mixer
            .as_ref()
            .unwrap()
            .assets
            .values()
            .all(|a| a.duration > 0.)
        {
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }
    lua.load("for _,item in batch do assert(item.IsReady and item.TimeLength==1) end")
        .exec()
        .unwrap();
}
#[test]
fn decoder_failure_clears_pending_starts_once_and_allows_asset_replacement() {
    for immediate in [false, true] {
        let (lua,ctx,scheduler) = setup();
        let (sender, receiver) = mpsc::channel();
        {
            let mut store = ensure_store(&lua);
            let mixer = store.mixer.as_mut().unwrap();
            mixer.assets.insert("rbxassetid://9999".into(), Asset {
                pending: Some(receiver),
                ..Default::default()
            });
        }
        lua.load(r#"
            backup=Instance.new("AudioPlayer",audio)
            backup.Asset=p.Asset
            assert(backup.IsReady)
            p.Asset="rbxassetid://9999"
            changes,ended=0,0
            p:GetPropertyChangedSignal("IsPlaying"):Connect(function() changes+=1 end)
            p.Ended:Connect(function() ended+=1 end)
            local now=audio:GetMixerTime()
            first=p:Play(now+.01)
            later=p:Play(now+.2)
            stop=p:Stop(now+.3)
        "#).exec().unwrap();
        if immediate {
            lua.load("p:Play()").exec().unwrap();
        }
        pump(&lua,&scheduler);
        lua.load("assert(p.IsPlaying and changes==1,tostring(changes))").exec().unwrap();
        sender.send(None).unwrap();
        super::super::step(&lua,&ctx,0.05).unwrap();
        pump(&lua,&scheduler);
        lua.load(r#"
            assert(not p.IsPlaying,"failed asset still playing")
            assert(not p.IsReady and p.TimePosition==0)
            assert(changes==2 and ended==0,tostring(changes))
            assert(not p:Cancel(first) and not p:Cancel(later) and not p:Cancel(stop))
        "#).exec().unwrap();
        super::super::step(&lua,&ctx,0.5).unwrap();
        pump(&lua,&scheduler);
        lua.load(r#"
            assert(changes==2 and ended==0 and not p.IsPlaying)
            p.Asset=backup.Asset
            p:Play()
        "#).exec().unwrap();
        super::super::step(&lua,&ctx,0.05).unwrap();
        lua.load("assert(p.IsReady and p.IsPlaying and math.abs(p.TimePosition-.05)<1e-6)")
            .exec().unwrap();
    }
}

#[test]
fn scheduled_start_waits_for_decoded_audio_before_counting_samples() {
    let (lua,ctx,_) = setup();
    // Hold the ready fixture behind a pending decoder for exactly 512 frames.
    let (sender, receiver) = mpsc::channel();
    let loaded = {
        let mut store = ensure_store(&lua);
        let mixer = store.mixer.as_mut().unwrap();
        let player = mixer.players.values_mut().next().unwrap();
        player.ready = false;
        mixer.assets.insert(player.uri.clone(), Asset {
            pending: Some(receiver),
            ..Default::default()
        }).unwrap()
    };
    lua.load(r#"
        meter=Instance.new("AudioAnalyzer",audio)
        rec=Instance.new("AudioRecorder",audio)
        for _,node in {meter,rec} do
            local w=Instance.new("Wire",audio)
            w.SourceInstance,w.TargetInstance=p,node
        end
        local now=audio:GetMixerTime()
        p:Play(now+128/48000)
        p:Stop(now+768/48000)
        rec:RecordAsync()
    "#).exec().unwrap();
    super::super::step(&lua,&ctx,512./RATE).unwrap();
    lua.load("assert(not p.IsReady and p.TimePosition==0 and meter.PeakLevel==0)").exec().unwrap();
    sender.send(Some(audio_samples::Loaded {
        duration: loaded.duration,
        pcm: Some(Rc::try_unwrap(loaded.samples.unwrap()).ok().unwrap()),
    })).unwrap();
    for frames in [128,384] {
        super::super::step(&lua,&ctx,frames as f64/RATE).unwrap();
        let rms = lua.load("return meter.RmsLevel").eval::<f64>().unwrap();
        let mut checked = false;
        recording::visit_samples(&lua,|pcm| {
            assert!(pcm.samples[..512].iter().all(|&x| x==0));
            let energy=pcm.samples.iter().map(|v| (*v as f64/32768.).powi(2)).sum::<f64>();
            let expected=(energy/1024.).sqrt();
            assert!(expected>0.1 && (rms-expected).abs()<0.0001,"{rms} vs {expected}");
            checked = true;
        });
        assert!(checked);
    }
    lua.load("assert(p.IsReady and not p.IsPlaying and math.abs(p.TimePosition-256/48000)<1e-6)")
        .exec().unwrap();
}

#[test]
fn scheduled_actions_are_sample_clocked_even_in_a_single_tick() {
    let mut p = Player {
        speed: 1.,
        play_range: [0., 3.],
        loop_range: [0., 3.],
        ..Default::default()
    };
    p.actions.push(Action {
        at: 0.8,
        id: 2,
        play: false,
    });
    p.actions.push(Action {
        at: 0.2,
        id: 1,
        play: true,
    });
    p.tick(0., 1., 3., &mut vec![]);
    assert!(!p.active());
    assert!((p.position - 0.6).abs() < 1e-9);
}

#[test]
fn recording_roundtrips_pcm_and_rejects_upstream_device_input() {
    let (lua,ctx,s)=setup();
    lua.load(r#"
        rec=Instance.new("AudioRecorder",audio)
        fader=Instance.new("AudioFader",audio)
        fader.Volume=.5
        function link(a,b)
            local w=Instance.new("Wire",audio)
            w.SourceInstance,w.TargetInstance=a,b
            assert(w.Connected)
            return w
        end
        link(p,fader)
        link(fader,rec)
        p.Volume=1
        p:Play()
        assert(rec:CanRecordAsync())
        rec:RecordAsync()
        assert(rec.IsRecording)
    "#).exec().unwrap();
    super::super::step(&lua,&ctx,0.25).unwrap();
    lua.load(r#"
        rec:Stop()
        assert(not rec.IsRecording and math.abs(rec.TimeLength-.25)<.0001)
        local function bytes() return stats():GetMemoryUsageMbForTag("Sounds")*1048576 end
        local before = bytes()
        local data=rec:GetTemporaryContent()
        assert(bytes()==before, "temporary content counted the same recording twice")
        assert(data==rec:GetTemporaryContent() and data~=Content.none)
        replay=Instance.new("AudioPlayer",audio)
        replay.AudioContent=data
        assert(replay.IsReady and replay.TimeLength==rec.TimeLength)
        assert(bytes()-before < 12000*2, "replay double-counted the recording")
        local shared = bytes()
        rec:Clear()
        assert(bytes()==shared, "replay still owns the samples")
        assert(rec.TimeLength==0 and rec:GetTemporaryContent()==Content.none)
        task.spawn(function() recorded=replay:GetWaveformAsync(NumberRange.new(0,32/48000),32) end)
        local device=Instance.new("AudioDeviceInput",audio)
        link(device,fader)
        assert(rec:GetUnrecordableInstancesAsync()[1]==device)
        assert(not rec:CanRecordAsync() and not pcall(rec.RecordAsync,rec))
        local filter=Instance.new("AudioFilter")
        filter.Gain=6
        assert(math.abs(filter:GetGainAt(filter.Frequency)-6)<.01)
        filter.FilterType=Enum.AudioFilterType.Lowpass12dB
        assert(math.abs(filter:GetGainAt(filter.Frequency)+3.01)<.05)
        assert(filter:GetGainAt(100)>filter:GetGainAt(20000))
    "#).exec().unwrap();
    pump(&lua,&s);
    lua.load("assert(math.abs(recorded[9]-.25)<.001 and math.abs(recorded[25]+.25)<.001)").exec().unwrap();
}

#[test]
fn analyzer_never_backfills_before_a_seeked_start() {
    let (lua,ctx,_) = setup();
    super::super::step(&lua,&ctx,0.5).unwrap();
    lua.load(r#"
        meter=Instance.new("AudioAnalyzer",audio)
        local w=Instance.new("Wire",audio)
        w.SourceInstance,w.TargetInstance=p,meter
        p.TimePosition=1-256/48000
        p:Play()
    "#).exec().unwrap();
    for frames in [128,256] {
        super::super::step(&lua,&ctx,frames as f64/RATE).unwrap();
        let rms=lua.load("return meter.RmsLevel").eval::<f64>().unwrap();
        let expected=(frames as f64/1024./8.).sqrt();
        assert!((rms-expected).abs()<0.001, "{rms} vs {expected}");
    }
}

#[test]
fn analyzer_preserves_natural_end_and_scheduled_restart_samples() {
    for scheduled in [false, true] {
        let (lua,ctx,_) = setup();
        lua.load(r#"
            rec=Instance.new("AudioRecorder",audio)
            meter=Instance.new("AudioAnalyzer",audio)
            for _,node in {rec,meter} do
                local w=Instance.new("Wire",audio)
                w.SourceInstance,w.TargetInstance=p,node
            end
            p.PlaybackRegion=NumberRange.new(.25,.2578125)
            p:Play()
            rec:RecordAsync()
        "#).exec().unwrap();
        if scheduled {
            lua.load("p:Play(audio:GetMixerTime()+512/48000)").exec().unwrap();
        }
        for frames in [128,256,640,256,768] {
            super::super::step(&lua,&ctx,frames as f64/RATE).unwrap();
            let rms=lua.load("return meter.RmsLevel").eval::<f64>().unwrap();
            let mut checked=false;
            recording::visit_samples(&lua,|pcm| {
                let window=&pcm.samples[pcm.samples.len().saturating_sub(1024)..];
                let energy=window.iter().map(|v| (*v as f64/32768.).powi(2)).sum::<f64>();
                let expected=(energy/1024.).sqrt();
                assert!((rms-expected).abs()<0.0001,
                    "scheduled={scheduled}, sample {}: {rms} vs {expected}", pcm.samples.len());
                checked=true;
            });
            assert!(checked);
        }
        lua.load("assert(not p.IsPlaying and p.TimePosition==.2578125)").exec().unwrap();
        super::super::step(&lua,&ctx,0.11).unwrap();
        assert!(ensure_store(&lua).mixer.as_ref().unwrap().players.values().all(|p| p.timeline.is_none()));
    }
}

#[test]
fn scheduled_loop_meter_matches_recording_across_ticks() {
    let (lua,ctx,_) = setup();
    lua.load(r#"
        rec=Instance.new("AudioRecorder",audio)
        meter=Instance.new("AudioAnalyzer",audio)
        for _,node in {rec,meter} do
            local w=Instance.new("Wire",audio)
            w.SourceInstance,w.TargetInstance=p,node
        end
        p.Looping=true
        p.LoopRegion=NumberRange.new(4/48000,12/48000)
        local now=audio:GetMixerTime()
        p:Play(now+64/48000)
        p:Stop(now+800/48000)
        rec:RecordAsync()
    "#).exec().unwrap();
    for _ in 0..4 {
        super::super::step(&lua,&ctx,256./RATE).unwrap();
    }
    let rms=lua.load("return meter.RmsLevel").eval::<f64>().unwrap();
    assert!(rms>0.3);
    recording::visit_samples(&lua,|pcm| {
        let energy=pcm.samples.iter().map(|v| (*v as f64/32768.).powi(2)).sum::<f64>();
        assert!((rms-(energy/1024.).sqrt()).abs()<0.0001);
    });
}

#[test]
fn analyzer_matches_recording_for_scheduled_gaps_inside_one_window() {
    let (lua,ctx,_) = setup();
    lua.load(r#"
        rec=Instance.new("AudioRecorder",audio)
        meter=Instance.new("AudioAnalyzer",audio)
        for _,node in {rec,meter} do
            local w=Instance.new("Wire",audio)
            w.SourceInstance,w.TargetInstance=p,node
        end
        local now=audio:GetMixerTime()
        p:Play(now+128/48000)
        p:Stop(now+384/48000)
        p:Play(now+640/48000)
        p:Stop(now+896/48000)
        rec:RecordAsync()
    "#).exec().unwrap();
    for (frames, audible) in [(1024,512),(256,384),(768,0)] {
        super::super::step(&lua,&ctx,frames as f64/RATE).unwrap();
        let rms=lua.load("return meter.RmsLevel").eval::<f64>().unwrap();
        let expected=(audible as f64/1024./8.).sqrt();
        assert!((rms-expected).abs()<0.0001,"{rms} vs {expected}");
        recording::visit_samples(&lua,|pcm| {
            let window=&pcm.samples[pcm.samples.len()-1024..];
            let energy=window.iter().map(|v| (*v as f64/32768.).powi(2)).sum::<f64>();
            assert!((rms-(energy/1024.).sqrt()).abs()<0.0001);
        });
    }
}

#[test]
fn scheduled_recording_preserves_silence_and_sample_boundaries() {
    let (lua,ctx,s)=setup();
    lua.load(r#"
        rec=Instance.new("AudioRecorder",audio)
        local w=Instance.new("Wire",audio)
        w.SourceInstance,w.TargetInstance=p,rec
        local now=audio:GetMixerTime()
        p.Volume=1
        p:Play(now+0.05)
        p:Stop(now+0.15)
        rec:RecordAsync()
    "#).exec().unwrap();
    super::super::step(&lua,&ctx,0.25).unwrap();
    lua.load(r#"
        rec:Stop()
        assert(not p.IsPlaying and math.abs(p.TimePosition-0.10)<1e-5)
        local replay=Instance.new("AudioPlayer",audio)
        replay.AudioContent=rec:GetTemporaryContent()
        assert(replay.IsReady and replay.TimeLength==.25)
        task.spawn(function()
            before=replay:GetWaveformAsync(NumberRange.new(0,32/48000),32)
            during=replay:GetWaveformAsync(NumberRange.new(.05,.05+32/48000),32)
            after=replay:GetWaveformAsync(NumberRange.new(.20,.20+32/48000),32)
        end)
    "#).exec().unwrap();
    pump(&lua,&s);
    lua.load("assert(before[9]==0 and math.abs(during[9]-.5)<.001 and after[9]==0)").exec().unwrap();
}
