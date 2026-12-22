//! Экспорт через тот же путь GDI+, что и в главном окне, без запуска приложения.
use super::*;
use std::ptr::null_mut;

fn save_png(bmp:HBITMAP,name:&str) {
    let dir=std::path::PathBuf::from(std::env::var_os("NM_PREV").expect("Set NM_PREV to a preview directory"));
    std::fs::create_dir_all(&dir).unwrap();
    let path=dir.join(format!("{name}.png"));
    let encoder=windows_sys::core::GUID::from_u128(0x557cf406_1a04_11d3_9a73_0000f81ef32e);
    unsafe {
        let mut image=null_mut();
        assert_eq!(gp::GdipCreateBitmapFromHBITMAP(bmp,null_mut(),&mut image),0);
        assert_eq!(gp::GdipSaveImageToFile(image.cast(),crate::util::w(path.to_str().unwrap()).as_ptr(),&encoder,std::ptr::null()),0);
        gp::GdipDisposeImage(image.cast());
    }
}

#[test]
#[ignore = "Export native PNG gallery into NM_PREV in an isolated test process"]
fn export_headers() {
    let (w,h,gap)=(1152,HEIGHT as i32,10);
    let keys=crate::theme::THEMES.map(|t|t.key);
    crate::i18n::set_english(false);
    unsafe {
        let mut token=0usize;
        let input=gp::GdiplusStartupInput{GdiplusVersion:1,DebugEventCallback:0,SuppressBackgroundThread:0,SuppressExternalCodecs:0};
        assert_eq!(gp::GdiplusStartup(&mut token,&input,null_mut()),0);
        let screen=GetDC(null_mut());
        let mem=CreateCompatibleDC(screen);
        let page=CreateCompatibleDC(screen);
        let frame=CreateCompatibleBitmap(screen,w,h);
        let sh=(h+gap)*keys.len() as i32-gap;
        let sheet=CreateCompatibleBitmap(screen,w,sh);
        let sampler=CreateCompatibleDC(screen);
        let sample=CreateCompatibleBitmap(screen,w,sh);
        let orig=SelectObject(sampler,sample);
        PatBlt(sampler,0,0,w,sh,BLACKNESS);
        for st in &crate::style::STYLES {
            crate::style::set(st.key);
            let was=SelectObject(page,sheet);
            PatBlt(page,0,0,w,sh,BLACKNESS);
            for (i,key) in keys.iter().enumerate() {
                let bg=if *key=="light"{crate::theme::get(key).bg}else{st.theme.as_ref().unwrap().bg};
                let mut b=Banner::new(key,w,h,1.).styled(st.key,bg);
                let old=SelectObject(mem,frame);
                b.draw(mem);
                let scene=b.scene;
                assert!(!scene.is_null());
                b.time=2.4;
                b.draw(mem);
                assert_eq!(b.scene,scene);
                let y=i as i32*(h+gap);
                assert_ne!(BitBlt(page,0,y,w,h,mem,0,0,SRCCOPY),0);
                let choices=["neon","graphite","graphite","neon","hud","terminal","graphite"];
                if st.key==choices[i] {assert_ne!(BitBlt(sampler,0,y,w,h,mem,0,0,SRCCOPY),0);}
                SelectObject(mem,old);
                save_png(frame,&format!("{}-{key}",st.key));
            }
            SelectObject(page,was);
            save_png(sheet,st.key);
        }
        SelectObject(sampler,orig);
        save_png(sample,"gallery");
        for bmp in [sample,sheet,frame] {DeleteObject(bmp);}
        for dc in [sampler,page,mem] {DeleteDC(dc);}
        ReleaseDC(null_mut(),screen);
        gp::GdiplusShutdown(token);
    }
}

#[test]
fn refresh_at_same_size() {
    let mut slot = None;
    let bg = 0x07070d;
    // При повторной отрисовке анимация продолжается, при смене оформления начинается заново.
    Banner::current(&mut slot, "ny", 1152, 76, "neon", bg).time = 12.;
    assert_eq!(Banner::current(&mut slot, "ny", 1152, 76, "neon", bg).time, 12.);
    for (theme, style, color) in [
        ("winter", "neon", bg), ("winter", "hud", bg), ("winter", "hud", 0x111316),
        ("light", "hud", 0xf3f3f3), ("light", "terminal", 0xf3f3f3),
    ] {
        let b = Banner::current(&mut slot, theme, 1152, 76, style, color);
        assert_eq!((b.key, b.style, b.bg, b.time), (theme, style, color, 0.));
        b.time = 12.;
    }
}
