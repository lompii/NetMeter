//! Общие элементы рабочих окон перевода и записи.
use super::*;
use crate::style;

impl Ui {
    fn over(&self, r: RECT) -> bool {
        self.mouse().is_some_and(|(x,y)| x>=r.left && x<r.right && y>=r.top && y<r.bottom)
    }
    fn tile(&self, r: RECT, color: u32) {
        self.fill_r(r.left,r.top,r.right,r.bottom,color);
    }
    fn center_text(&self, r: RECT, text: &str, font: Font, color: u32) {
        let (w,h) = self.measure(text,font);
        self.draw(r.left+(r.right-r.left-w)/2, r.top+(r.bottom-r.top-h)/2,text,font,color);
    }
    fn stroke(&self, x:i32, y:i32, points:&[(i32,i32)], color:u32) {
        let pts:Vec<POINT>=points.iter().map(|(a,b)|POINT {x:x+self.s(*a as f64),y:y+self.s(*b as f64)}).collect();
        unsafe {
            let pen=CreatePen(PS_SOLID,self.s(1.7).max(1),cref(color));
            let old=SelectObject(self.dc,pen);
            Polyline(self.dc,pts.as_ptr(),pts.len() as i32);
            SelectObject(self.dc,old);
            DeleteObject(pen);
        }
    }
    fn glyph(&self, x:i32, y:i32, id:usize, ink:u32) {
        let pen=|p:&[(i32,i32)]| self.stroke(x,y,p,ink);
        match id {
            0 => {
                pen(&[(-5,-9),(-10,-9),(-10,-4)]); pen(&[(5,-9),(10,-9),(10,-4)]);
                pen(&[(-5,9),(-10,9),(-10,4)]); pen(&[(5,9),(10,9),(10,4)]);
                pen(&[(-6,0),(6,0)]);
            }
            1 => {
                pen(&[(-4,-8),(-8,-8),(-8,10),(8,10),(8,-8),(4,-8)]);
                pen(&[(-4,-10),(4,-10),(4,-6),(-4,-6),(-4,-10)]);
                pen(&[(-4,0),(4,0)]); pen(&[(-4,4),(2,4)]);
            }
            2 => for (dx,h) in [(-10,2),(-5,6),(0,10),(5,5),(10,3)] { pen(&[(dx,-h),(dx,h)]); }
            3 | 4 => {
                pen(&[(0,-9),(6,-7),(9,-2),(9,3),(5,8),(-1,9),(-7,6),(-9,1),(-8,-5),(-4,-8),(0,-9)]);
                if id==3 { pen(&[(0,-6),(0,0),(4,3)]); }
                else { self.fill(x-self.s(4.),y-self.s(4.),x+self.s(4.),y+self.s(4.),ink); }
            }
            5 => {pen(&[(-6,-9),(9,0),(-6,9),(-6,-9)]);}
            _ => {
                pen(&[(-10,-8),(10,-8),(10,5),(-1,5),(-6,10),(-6,5),(-10,5),(-10,-8)]);
                pen(&[(-5,-3),(5,-3)]);pen(&[(-5,1),(2,1)]);
            }
        }
    }

    /// Логотип приложения и постоянно доступная навигация.
    pub fn studio(&mut self, replay:bool, tabs:&[&str], selected:usize) -> usize {
        let (x,y,r)=(self.x,self.y,self.x+self.width);
        let h=self.s(40.);
        let accent=style::accent();
        self.fill_r(x,y,x+h,y+h,style::primary());
        self.glyph(x+h/2,y+h/2,if replay{5}else{6},style::on_primary());
        let title=if replay {"Replay Desk"} else {"Translate Desk"};
        let (_,th)=self.measure(title,Font::Big);
        self.draw(x+h+self.s(12.),y+(h-th)/2,title,Font::Big,FG);
        let mut right=r;
        let mut next=selected;
        for (i,title) in tabs.iter().enumerate().rev() {
            let (tw,_)=self.measure(title,Font::Bold);
            let area=RECT{left:right-tw-self.s(30.),top:y+self.s(3.),right,bottom:y+h-self.s(3.)};
            let on=selected==i;
            if on || self.over(area) {
                self.tile(area,if on {mix_u32(bg(),accent,0.15)} else {btn()});
            }
            self.center_text(area,title,Font::Bold,if on {accent}else{FG});
            if self.clicked(area) {next=i;}
            right=area.left-self.s(3.);
        }
        self.y+=h+self.s(14.);
        self.fill(x,self.y,r,self.y+1,mix_u32(bg(),FG,0.14));
        self.gap(15.);
        next
    }

    pub fn actions(&mut self, items:[(usize,&str,&str,bool);3]) -> Option<usize> {
        let gap=self.s(10.);
        let w=(self.width-2*gap)/3;
        let y=self.y;
        let h=self.s(68.);
        let mut hit=None;
        for (i,(icon,title,hint,on)) in items.iter().enumerate() {
            let x=self.x+(w+gap)*i as i32;
            let r=RECT{left:x,top:y,right:if i==2 {self.x+self.width} else {x+w}, bottom:y+h};
            let col=if *on {0xff666e} else {style::accent()};
            let hot=self.over(r);
            self.tile(r,mix_u32(card(),col,if hot {0.20} else if *on {0.12} else {0.}));
            let l=x+self.s(14.);
            let t=y+self.s(15.);
            self.fill_r(l,t,l+self.s(38.),t+self.s(38.),mix_u32(card(),col,0.13));
            self.glyph(l+self.s(19.),y+h/2,*icon,col);
            self.draw(x+self.s(65.),y+self.s(15.),title,Font::Bold,FG);
            self.draw(x+self.s(65.),y+self.s(36.),hint,Font::Norm,if *on {col} else {DIM});
            if self.clicked(r) {hit=Some(i);}
        }
        self.y+=h+self.s(16.);
        hit
    }

    pub fn language_panel(&mut self, caption:&str, code:&str, options:&[(&str,&str)], id:u32, init:&str, readonly:bool) -> (String,Option<String>) {
        let (x,y,w)=(self.x,self.y,self.width);
        let (_,th)=self.measure("Ag",Font::Norm);
        let h=self.s(75.)+th*8;
        let color=if readonly {style::accent()} else {FG};
        self.fill_r(x,y,x+w,y+h,mix_u32(card(),color,if readonly {0.22} else {0.10}));
        self.fill_r(x+1,y+1,x+w-1,y+h-1,card());
        self.draw(x+self.s(16.),y+self.s(17.),caption,Font::Bold,color);
        let label=options.iter().find(|v|v.0==code).map_or("Авто",|v|v.1);
        let right=x+w-self.s(12.);
        let r=RECT{left:right-self.s(138.),top:y+self.s(10.),right,bottom:y+self.s(40.)};
        self.tile(r,if self.over(r){mix_u32(btn(),color,0.12)}else{btn()});
        self.center_text(RECT{right:right-self.s(16.),..r},label,Font::Bold,FG);
        self.stroke(right-self.s(16.),y+self.s(25.),&[(-4,-2),(0,2),(4,-2)],color);
        let mut next=None;
        if self.clicked(r) {
            unsafe {
                let menu=CreatePopupMenu();
                for (i,(key,name)) in options.iter().enumerate() {
                    AppendMenuW(menu,if *key==code {MF_CHECKED} else {MF_STRING},i+1,crate::util::w(name).as_ptr());
                }
                let mut at=POINT{x:r.left,y:r.bottom};
                ClientToScreen(self.hwnd,&mut at);
                let pick=TrackPopupMenu(menu,TPM_RETURNCMD|TPM_NONOTIFY,at.x,at.y,0,self.hwnd,std::ptr::null());
                DestroyMenu(menu);
                if pick>0 && options[pick as usize-1].0!=code { next=Some(options[pick as usize-1].0.to_owned()); }
            }
        }
        self.fill_r(x+self.s(9.),y+self.s(49.),x+w-self.s(9.),y+h-self.s(9.),btn());
        self.set_area(x+self.s(14.),y+self.s(54.),w-self.s(28.));
        let text=self.area(id,init,8,readonly);
        self.set_area(x,y+h,w);
        (text,next)
    }

    pub fn buffer_panel(&mut self, ready:u32, max:u32, running:bool, recording:bool, info:&str) -> bool {
        let (x,y,w)=(self.x,self.y,self.width);
        let pad=self.s(18.);
        let h=self.s(120.);
        let col=if recording {0xff717a} else {style::accent()};
        self.fill_r(x,y,x+w,y+h,card());
        let label=if recording {"Запись видео"} else if running {"Буфер включён"} else {"Буфер выключен"};
        let dot=if running {col} else {DIM};
        self.fill_r(x+pad,y+self.s(20.),x+pad+self.s(8.),y+self.s(28.),dot);
        self.draw(x+pad+self.s(16.),y+self.s(15.),label,Font::Bold,FG);
        self.draw(x+pad,y+self.s(38.),info,Font::Norm,DIM);
        let area=RECT{left:x+w-pad-self.s(158.),top:y+self.s(14.),right:x+w-pad,bottom:y+self.s(50.)};
        self.tile(area, if running {if self.over(area){mix_u32(btn(),col,0.12)}else{btn()}} else {style::primary()});
        self.center_text(area,if running {"Остановить буфер"} else {"Включить буфер"},Font::Bold,if running {FG}else{style::on_primary()});
        let span=w-2*pad;
        let top=y+self.s(68.);
        for i in 0..60 {
            let left=x+pad+span*i/60;
            let right=x+pad+span*(i+1)/60-self.s(2.);
            let active=running && (i as u32)*max<ready*60;
            self.fill(left,top,right,top+self.s(10.),if active {col}else{mix_u32(card(),DIM,0.27)});
        }
        for i in 0..=4 {
            let caption=format!("{} с",max*i/4);
            let (tw,_)=self.measure(&caption,Font::Norm);
            self.draw(x+pad+(span-tw)*(i as i32)/4,top+self.s(16.),&caption,Font::Norm,DIM);
        }
        self.y+=h+self.s(10.);
        self.clicked(area)
    }

    pub fn clip_row(&mut self, name:&str, meta:&str) -> Option<usize> {
        let (x,y,w)=(self.x,self.y,self.width);
        let h=self.s(54.);
        let rect=RECT{left:x,top:y,right:x+w,bottom:y+h};
        let hot=self.over(rect);
        self.tile(rect,if hot {mix_u32(card(),style::accent(),0.07)} else {card()});
        self.glyph(x+self.s(27.),y+h/2,5,style::accent());
        let name=if name.chars().count()>42 {format!("{}…",name.chars().take(41).collect::<String>())} else {name.into()};
        self.draw(x+self.s(55.),y+self.s(8.),&name,Font::Bold,FG);
        self.draw(x+self.s(55.),y+self.s(29.),meta,Font::Norm,DIM);
        let mut right=x+w-self.s(10.);
        let mut hit=None;
        for (i,label) in ["Открыть","Путь","В облако","Удалить"].iter().enumerate().rev() {
            let (tw,_) = self.measure(label,Font::Bold);
            let a=RECT{left:right-tw-self.s(22.),top:y+self.s(12.),right,bottom:y+h-self.s(12.)};
            self.tile(a,if self.over(a){mix_u32(btn(),style::accent(),0.12)}else{btn()});
            self.center_text(a,label,Font::Bold,if i==3 {BAD}else{FG});
            if self.clicked(a){hit=Some(i);}
            right=a.left-self.s(6.);
        }
        if self.clicked(RECT{right,..rect}) {hit=Some(0);}
        self.y+=h+self.s(6.);
        hit
    }
}
