//! Все элементы сцены заданы в логических координатах. Ширина зависит от масштаба окна.
use super::*;
type Pt = (f64, f64);

#[derive(Clone, Copy)]
struct Ink {
    sky: u32, horizon: u32, far: u32, mid: u32, near: u32, lit: u32, sun: u32,
}

fn inks(b: &Banner) -> Ink {
    let neon = b.style == "neon";
    let mut c = match (b.key, neon) {
        ("ny", true) => [0x170a49,0xf14aac,0x8332ac,0x411079,0x100b33,0x24fff2,0xffeba3],
        ("ny", _) => [0x101840,0x6283ce,0x465999,0x273664,0x101e3e,0x9dedff,0xffcf72],
        ("winter", true) => [0x140949,0x16d7df,0x4351c5,0x2c208b,0x0d0b32,0x34ffdf,0xf5f5ff],
        ("winter", _) => [0x062341,0x68c7d6,0x4687ab,0x27537f,0x0c213f,0x9bf8f1,0xe0faff],
        ("spring", true) => [0x281064,0xff6abd,0x9743a4,0x60156f,0x22103e,0xff3ed8,0xffdfb4],
        ("spring", _) => [0x645886,0xffb4a6,0xb27994,0x694873,0x321e48,0xff9eac,0xffedc7],
        ("summer", true) => [0x290a63,0xff3097,0xaf2aa3,0x58229c,0x13093a,0x22ecea,0xffec55],
        ("summer", _) => [0x6549a2,0xff874c,0xe35971,0x83376c,0x301947,0xfeb276,0xffeda4],
        ("autumn", true) => [0x381448,0xff8135,0xcf3962,0x76235b,0x230d35,0xffaf23,0xffe094],
        ("autumn", _) => [0x763549,0xffb955,0xd76236,0x8d3025,0x381d2d,0xffad37,0xffea93],
        ("light", _) => [0x80c8f1,0xfff6dc,0x91c5d7,0x6b9ac0,0x366597,0x147bd5,0xfffeeb],
        (_, true) => [0x0a0f3e,0xa845ed,0x5139bb,0x241d6b,0x090c2c,0x22f4ff,0xff6bf7],
        _ => [0x10223b,0x6a9fc9,0x39628b,0x203655,0x0d192f,0x86dfff,0xffdaa1],
    };
    if b.key!="light" {
        if b.style == "hud" {
            c[0] = mix(c[0], 0x1d2123, 0.56);
            c[1] = mix(c[1], 0xff9746, 0.56);
            c[2] = mix(c[2], 0xaf5727, 0.36);
            c[3] = mix(c[3], 0x452e23, 0.45);
            c[4] = 0x14181e;
            c[5] = 0xff9632;
        } else if b.style == "terminal" {
            c[0] = mix(c[0],0x0b1024,0.45);
            c[1] = mix(c[1],0x8d82ff,0.27);
            c[3] = mix(c[3],0x152042,0.44);
            c[4] = 0x0a1022;
            c[5] = mix(c[5],0x5bfbd3,0.52);
        }
    }
    Ink { sky:c[0], horizon:c[1], far:c[2], mid:c[3], near:c[4], lit:c[5], sun:c[6] }
}

fn unit(seed: i32) -> f64 {
    let mut v = (seed as u32).wrapping_add(0x6d2b79f5);
    v ^= v >> 16;
    v = v.wrapping_mul(0x7feb352d);
    v ^= v >> 15;
    v = v.wrapping_mul(0x846ca68b);
    (v ^ (v >> 16)) as f64 / u32::MAX as f64
}

fn fade(t: f64) -> f64 {
    let t = t.clamp(0.,1.);
    t*t*(3.-2.*t)
}

fn scaled(dc: HDC, s: f64) -> G {
    let g = G::new(dc);
    if !g.0.is_null() {
        unsafe { gp::GdipScaleWorldTransform(g.0, s as f32, s as f32, gp::MatrixOrderAppend); }
    }
    g
}

impl G {
    fn rect(&self, x:f64, y:f64, w:f64, h:f64, col:u32) {
        self.polygon(&[(x,y),(x+w,y),(x+w,y+h),(x,y+h)],col);
    }
    fn disc(&self,x:f64,y:f64,r:f64,c:u32) { self.ellipse(x-r,y-r,x+r,y+r,c); }
    fn line(&self,a:Pt,b:Pt,col:u32,sw:f64) { self.lines(&[a,b],col,sw); }
    fn halo(&self,x:f64,y:f64,r:f64,col:u32,a:f64) {
        for i in (1..=12).rev() {
            let p = i as f64 / 12.;
            self.disc(x,y,r*p,alpha(col,a*(1.-p)*0.31));
        }
    }
    fn spark(&self,x:f64,y:f64,r:f64,c:u32) {
        self.polygon(&[(x,y-r),(x+r*0.17,y-r*0.19),(x+r*0.78,y),(x+r*0.17,y+r*0.19),
                       (x,y+r),(x-r*0.17,y+r*0.19),(x-r*0.78,y),(x-r*0.17,y-r*0.19)],c);
    }
}

struct Art<'a> {
    b: &'a Banner,
    c: Ink,
    w: f64,
    g: G,
}

impl Art<'_> {
    fn neon(&self) -> bool { self.b.style=="neon" }
    fn sky(&self, data:&mut [u32]) {
        let b = self.b;
        let c = self.c;
        let winter = matches!(b.key,"winter"|"ny");
        let (sun,orb_y,radius) = self.orb();
        for x in 0..b.w {
            let u = x as f64 / b.w as f64;
            let dx = (u*self.w-sun)/self.w;
            let glow = (-dx*dx*42.).exp();
            let wave = 15.+11.*(u*19.+1.1).sin()+4.*(u*44.).sin();
            let rays = 0.80 + unit(x/3)*0.15 + (u*64.).sin()*0.05;
            for y in 0..b.h {
                let v = y as f64/b.h as f64;
                let k = fade(v*1.28);
                let mut col = mix(c.sky,c.horizon,k);
                if winter {
                    let d = (v*HEIGHT-wave)/14.;
                    let a = (-d*d*1.5).exp()*rays;
                    col = mix(col, c.lit, a * if b.key=="winter" {0.56} else {0.19});
                    if b.key=="winter" && d<0. {
                        col=mix(col,0x53ffc3,0.11*(-d*d*0.4).exp()*rays);
                    }
                }
                let d2=((u*self.w-sun).powi(2)+(v*HEIGHT-orb_y).powi(2))/(radius*radius);
                let halo=0.36*(-d2*0.36).exp();
                col=mix(col,c.sun, glow * (0.05+0.31*k)+halo);
                data[(y*b.w+x) as usize]=col;
            }
        }
    }

    fn orb(&self)->(f64,f64,f64) {
        let (x,y,r) = match self.b.key {
            "ny" => (0.695,21.,11.), "winter" => (0.77,21.,12.),
            "summer" => (0.704,36.,23.), "spring" => (0.70,29.,17.),
            "autumn" => (0.66,26.,16.), "light" => (0.648,23.,13.),
            _ => (0.714,26.,16.),
        };
        (self.w*x,y,r)
    }

    fn sky_details(&self) {
        let (g,c,w) = (&self.g,self.c,self.w);
        let (x,y,r) = self.orb();
        let winter = matches!(self.b.key,"winter"|"ny");
        if self.b.key!="light" {
            for i in 0..114 {
                let sx = w*(0.23+unit(1+i*5)*0.77);
                let sy = unit(2+i*5)*42.;
                if (sx-x).hypot(sy-y)<r+1. { continue; }
                let col = alpha(0xfff8eb, 0.25+unit(i*5+3)*0.65);
                if i%10==0 {g.spark(sx,sy,1.8+unit(i*5+4)*1.6,col);}
                else {g.disc(sx,sy,0.35+unit(i*5+4)*0.44,col);}
            }
        }
        if !winter {
            for i in 0..20 {
                let a = w*(0.27+unit(i*3+30)*0.78);
                let h = 6.+unit(i*3+31)*33.;
                let len = 17.+unit(i*3+32)*68.;
                g.polygon(&[(a,h),(a+len*0.24,h-1.3),(a+len*0.44,h-0.7),(a+len,h+0.2),
                            (a+len*0.73,h+0.8)],alpha(c.sun,0.15));
            }
        }

        if self.neon() && !winter {
            for i in 0..(r*2.) as i32 {
                if i as f64>r && i%4==1 {continue;}
                let dy=i as f64-r+0.5;
                let half=(r*r-dy*dy).max(0.).sqrt();
                g.rect(x-half,y+dy,half*2.,1.12,mix(c.sun,0xff468a,(i as f64/(2.*r)).powi(2)));
            }
        } else {
            g.disc(x,y,r,c.sun);
            if winter {
                for (dx,dy,rr) in [(-0.49,-0.1,0.2),(-0.15,0.52,0.15),(0.22,-0.4,0.1)] {
                    g.disc(x+r*dx,y+r*dy,r*rr,alpha(c.horizon,0.19));
                }
            }
        }
        if self.b.style=="hud" {
            for d in [4.,8.] {g.ellipse_line(x-r-d,y-r-d,x+r+d,y+r+d,alpha(c.sun,0.65),0.65);}
            for i in 0..4 {
                let a = i as f64*PI/2.;
                g.line((x+a.cos()*(r+2.),y+a.sin()*(r+2.)),(x+a.cos()*(r+13.),y+a.sin()*(r+13.)),c.sun,1.);
            }
        }
    }

    fn peaks(&self, base:f64, amplitude:f64, step:f64, color:u32, seed:i32, snow:bool) {
        let (g,c,w) = (&self.g,self.c,self.w);
        let mut x = w*0.16;
        let mut i = seed;
        while x<w+step {
            let d = step*(0.72+unit(i)*0.55);
            let h = amplitude*(0.42+0.58*unit(i+1)) * (1.-0.48*(-((x+d*0.5-self.orb().0)/75.).powi(2)).exp());
            let (px,py) = (x+d*(0.41+0.18*unit(i+2)),base-h);
            let top = [(x,base),(px-0.27*d,py+h*0.47),(px-0.18*d,py+h*0.35),
                       (px-0.14*d,py+h*0.37),(px,py),(px+0.13*d,py+h*0.22),
                       (px+0.17*d,py+h*0.2),(x+d,base)];
            g.polygon(&top,color);
            g.polygon(&[top[0],top[1],top[2],top[3],top[4],(px-0.045*d,py+h*0.4),
                       (px+0.02*d,py+h*0.62),(px-0.06*d,base)], mix(color,c.horizon,0.32));
            if snow {
                let ice = mix(c.lit,0xffffff,0.63);
                g.polygon(&[top[2],top[3],top[4],top[5],top[6],(px+0.24*d,py+h*0.37),
                    (px+0.11*d,py+h*0.29),(px+0.06*d,py+h*0.36),(px,py+h*0.17),
                    (px-0.06*d,py+h*0.35),(px-0.08*d,py+h*0.23),(px-0.15*d,py+h*0.5)],alpha(ice,0.77));
            }
            if self.neon() || self.b.style=="hud" { g.lines(&top,alpha(c.lit,0.67),0.86); }
            x += d*0.57;
            i += 7;
        }
    }

    fn lake(&self,y:f64) {
        let (g,c,w) = (&self.g,self.c,self.w);
        let x = self.orb().0;
        let n = (HEIGHT-y) as i32;
        for j in 0..n {
            g.rect(0.,y+j as f64,w,1.2,mix(mix(c.horizon,c.mid,0.52),c.near,j as f64/n as f64));
        }
        g.line((0.,y),(w,y),alpha(c.sun,0.68),0.9);
        for i in 0..230 {
            let (x0,y0) = (unit(i*7+70)*w,y+unit(i*7+71)*(HEIGHT-y));
            g.line((x0,y0),(x0+2.+unit(i*7+72)*34.,y0),alpha(c.sun,0.13+0.25*unit(i*7+73)),0.65);
        }
        for i in 0..60 {
            let v=unit(i*5+151);
            let a=x+(unit(i*5+152)-0.5)*(36.+v*88.);
            let b=y+(HEIGHT-y)*v;
            g.line((a,b),(a+unit(i*5+153)*18.,b),alpha(c.sun,0.84-v*0.66),0.94);
        }
    }

    fn fir(&self,x:f64,y:f64,h:f64,color:u32,snow:bool,festive:bool) {
        let g=&self.g;
        let c=self.c;
        let width=h*if festive {0.34} else {0.23};
        g.rect(x-h*0.027,y-h*0.45,h*0.054,h*0.49,color);
        for i in (0..4).rev() {
            let top=y-h+(i as f64)*h*0.175;
            let r=width*(0.36+i as f64*0.215);
            let end=top+h*(0.30+0.032*i as f64);
            let outline=[(x-r,end),(x-r*0.58,top+h*0.18),(x-r*0.64,top+h*0.19),
                         (x,top),(x+r*0.64,top+h*0.19),(x+r*0.58,top+h*0.18),(x+r,end)];
            g.polygon(&outline,mix(color,c.sky,i as f64*0.04));
            if h < 16. { continue; }
            g.polygon(&[outline[0],outline[1],outline[2],outline[3],(x,end)],mix(color,c.lit,if festive {0.44} else {0.14}));
            if snow {
                let white=mix(c.lit,0xffffff,0.59);
                g.polygon(&[outline[0],outline[1],outline[2],outline[3],outline[4],outline[5],outline[6],
                    (x+r*0.6,end-h*0.026),(x+r*0.16,end-h*0.12),(x,end-h*0.084),
                    (x-r*0.26,end-h*0.13),(x-r*0.45,end-h*0.042)],alpha(white,if festive {0.36} else {0.63}));
            }
            if self.neon() {g.lines(&outline,alpha(c.lit,if festive {1.} else {0.72}),0.93);}
            if festive {
                let lights = [c.sun,0xff4c93,0xfbf7ec,c.lit];
                let bulbs=4+i*2;
                let mut line=Vec::new();
                for n in 0..=bulbs {
                    let f=n as f64/bulbs as f64;
                    let (bx,by)=(x+r*(f-0.5)*1.62,end-5.3+3.4*(f*PI).sin()-2.6*f);
                    line.push((bx,by));
                    let col=lights[((n+i*3)%4) as usize];
                    g.disc(bx,by,2.55,alpha(col,0.22));
                    g.disc(bx,by,1.08,col);
                }
                g.lines(&line,alpha(c.sun,0.78),0.61);
            }
        }
        if festive {
            g.halo(x,y-h-1.,12.,0xffcf51,0.78);
            let star:Vec<_>=(0..10).map(|i|{
                let t=i as f64*PI/5.-PI/2.;
                let rad=if i%2==0 {5.2} else {2.3};
                (x+rad*t.cos(),y-h-1.+rad*t.sin())
            }).collect();
            g.polygon(&star,0xfff5a8);
        }
    }

    fn house(&self,x:f64,y:f64,h:f64,col:u32) {
        let (g,c)=(&self.g,self.c);
        let f=|a:f64,b:f64|(x+h*a,y-h*b);
        let snow=matches!(self.b.key,"ny"|"winter");
        let roof=if snow {mix(c.lit,0xffffff,0.79)} else {mix(c.far,c.sun,0.32)};
        let lamp=if self.neon(){0xffc059}else{0xffdb83};
        g.rect(x+h*0.23,y-h*1.04,h*0.12,h*0.41,col);
        g.polygon(&[f(-0.78,0.),f(-0.78,0.49),f(-0.39,0.94),f(0.7,0.55),f(0.7,0.)],col);
        g.rect(x,y-h*0.51,h*0.7,h*0.51,mix(col,c.sky,0.49));
        g.polygon(&[f(-0.39,0.94),f(0.36,0.94),f(0.83,0.51),f(0.02,0.51)],roof);
        g.lines(&[f(-0.91,0.46),f(-0.4,0.99),f(0.06,0.49),f(0.85,0.49)],roof,h*0.095);
        for dx in [-0.615,-0.345,0.14,0.40] {
            g.halo(x+(dx+0.066)*h,y-h*0.28,h*0.24,lamp,0.40);
            g.rect(x+dx*h,y-h*0.37,h*0.136,h*0.216,lamp);
            if h>=16. {g.line(f(dx+0.067,0.15),f(dx+0.067,0.37),col,0.63);}
        }
        g.disc(x-h*0.4,y-h*0.625,h*0.058,lamp);
    }

    fn snowy(&self,ny:bool) {
        let (g,c,w)=(&self.g,self.c,self.w);
        self.peaks(56.,if ny{31.}else{47.},96.,c.far,44,true);
        self.peaks(66.,28.,118.,c.mid,567,false);
        for i in 0..165 {
            let x=w*(0.21+unit(i*3)*0.81);
            self.fir(x,58.+6.*(x/70.).sin(),4.+unit(i*3+1)*13.,c.mid,false,false);
        }
        self.lake(57.);
        for side in 0..2 {
            let a=if side==0 {0.18} else {1.};
            let d=if side==0 {1.} else {-1.};
            let len=w*if side==0 {0.42} else {0.15};
            let y=|u:f64| 56.+u*10.-(u*13.).sin()*1.9;
            let mut coast:Vec<Pt>=(0..=48).map(|i|{
                let u=i as f64/48.;(a*w+d*len*u,y(u))
            }).collect();
            coast.extend([(a*w+d*len*0.72,HEIGHT+1.),(a*w-d*0.15*w,HEIGHT+1.)]);
            g.polygon(&coast,c.near);
            g.lines(&coast[..49],mix(c.lit,0xffffff,0.47),2.);
            for i in 0..24 {
                let u=unit(333+i*2)*0.94;
                let x=a*w+d*len*u;
                self.fir(x,y(u)+1.,(9.+unit(334+i*2)*27.)*(1.-u*0.63),c.near,false,false);
            }
        }
        if ny {
            for (u,h) in [(0.52,15.),(0.55,20.),(0.58,12.),(0.84,14.),(0.87,20.),(0.896,15.)] {
                self.house(u*w,63.,h,c.near);
            }
            for (x,h) in [(0.442,25.),(0.455,33.),(0.482,21.),(0.977,33.),(0.995,49.)] {
                self.fir(x*w,75.,h,c.near,true,false);
            }
            self.fir(w*0.936,74.,60.,mix(c.mid,0x075444,0.58),true,true);
            for (start,stop,n) in [(0.24,0.59,3),(0.79,1.02,2)] {
                let mut points=Vec::new();
                let count=n*24;
                for k in 0..=count {
                    let f=k as f64/count as f64;
                    let x=w*(start+(stop-start)*f);
                    let y= -1.+9.*(f*PI*n as f64).sin().abs();
                    points.push((x,y));
                    if k%3==1 {
                        let col=[c.sun,0xff6889,c.lit,0xfde9bb][(k%4) as usize];
                        g.line((x,y),(x,y+2.),c.near,1.1);
                        g.halo(x,y+3.,6.4,col,0.42);
                        g.disc(x,y+3.,1.36,col);
                    }
                }
                g.lines(&points,alpha(c.near,0.88),1.1);
            }
        } else {
            self.house(w*0.537,64.,26.,c.near);
            for (x,h) in [(0.4,46.),(0.433,64.),(0.464,38.),(0.49,29.),(0.9,46.),(0.925,27.),(0.948,53.),(0.985,74.)] {
                self.fir(w*x,77.,h,c.near,true,false);
            }
        }
    }

    fn birds(&self,x:f64,y:f64) {
        for (dx,dy,s) in [(0.,0.,1.),(18.,-8.,0.8),(32.,-4.,0.6),(-12.,6.,0.5)] {
            let (u,v)=(x+dx,y+dy);
            self.g.lines(&[(u-6.*s,v-2.6*s),(u-2.5*s,v-2.*s),(u,v),(u+2.*s,v-2.*s),(u+6.*s,v-3.3*s)],
                         alpha(self.c.near,0.88),1.18);
        }
    }

    fn foliage(&self,x:f64,y:f64,r:f64,leaf:u32,k:i32) {
        let (g,c)=(&self.g,self.c);
        let outline=if self.neon(){mix(leaf,c.lit,0.63)}else{mix(leaf,c.sun,0.49)};
        for i in 0..36 {
            let a=i as f64*2.4;
            let z=unit(k+i*3).sqrt()*r;
            let (px,py)=(x+a.cos()*z*1.2,y+a.sin()*z*0.74);
            let rad=r*(0.15+unit(k+i*3+1)*0.26);
            let ink=mix(leaf,outline,unit(k+i*3+2)*0.59);
            if self.b.style=="hud" {
                g.polygon(&[(px-rad,py),(px-rad*0.3,py-rad),(px+rad,py-rad*0.35),(px+rad*0.45,py+rad)],ink);
            } else {
                g.disc(px,py,rad,ink);
            }
        }
        for i in 0..31 {
            let px=x+(unit(k+i*5+1)-0.5)*r*2.6;
            let py=y+(unit(k+i*5+3)-0.59)*r*1.72;
            g.disc(px,py,0.45+unit(k+7*i)*1.26,alpha(c.sun,0.73));
        }
    }

    fn orchard(&self,spring:bool) {
        let (g,c,w)=(&self.g,self.c,self.w);
        let bloom=if spring {if self.neon(){0xf739bc}else{0xff91bd}} else {0xff7a22};
        self.peaks(57.,31.,126.,c.far,65,false);
        self.peaks(64.,25.,186.,c.mid,92,false);
        self.lake(56.);
        self.birds(w*0.624,24.);
        for i in 0..24 {
            let x=w*(0.27+unit(i*3)*0.29);
            self.foliage(x,52.,6.+unit(i+22)*7.,mix(c.mid,bloom,0.33),i*29);
        }
        g.polygon(&[(0.,57.),(w*0.48,53.),(w*0.55,57.),(w*0.623,66.),(w*0.52,77.),(0.,77.)],c.near);
        g.polygon(&[(w*0.76,67.),(w*0.81,59.),(w*0.94,51.),(w,57.),(w,77.),(w*0.85,77.)],c.near);
        if spring {
            let x=w*0.84;
            g.rect(x-13.,40.,26.,23.,c.near);
            for i in 0..3 {
                let y=49.-i as f64*12.;
                let r=28.-i as f64*4.;
                g.rect(x-r*0.52,y,r*1.04,9.,c.near);
                for j in -2..=2 {g.rect(x-1.+j as f64*4.,y+2.,1.9,4.2,c.sun);}
                let roof=[(x-r,y-4.),(x-r*0.73,y-2.),(x-r*0.38,y-5.),(x,y-13.),
                          (x+r*0.38,y-5.),(x+r*0.73,y-2.),(x+r,y-4.),(x+r*0.77,y+1.),(x-r*0.77,y+1.)];
                g.polygon(&roof,c.near);
                g.lines(&roof[..7],c.lit,1.3);
                g.line((x-r*0.74,y+8.),(x+r*0.74,y+8.),mix(c.near,bloom,0.54),1.6);
            }
            g.line((x,7.),(x,16.),c.near,1.7);
            g.disc(x,8.,1.5,c.sun);
            // Арочный мост через реку.
            let bend=|v:f64| 62.-13.*(PI*v).sin();
            let left=w*0.494;
            let span=w*0.155;
            g.polygon(&[(w*0.63,65.),(w*0.652,59.),(w*0.688,64.),(w*0.652,67.)],c.near);
            for dy in [0.,-7.] {
                let arc:Vec<Pt>=(0..=36).map(|i|{let f=i as f64/36.; (left+span*f,bend(f)+dy)}).collect();
                g.lines(&arc,if dy==0.{c.near}else{c.lit},if dy==0.{3.8}else{1.35});
            }
            for i in 0..=16 {
                let f=i as f64/16.;
                let u=left+span*f;
                g.line((u,bend(f)-9.),(u,bend(f)+1.),c.near,1.45);
            }
        } else {
            self.house(w*0.837,59.,29.,c.near);
            self.house(w*0.801,61.,16.,c.near);
            for i in 0..25 {
                let x=if i%2==0 {w*(0.31+0.23*unit(i*4+3))} else {w*(0.86+0.16*unit(i*4))};
                let h=19.+unit(135+i)*31.;
                g.line((x,65.),(x,62.-h),c.near,2.6);
                self.foliage(x,65.-h*0.8,h*0.42,mix(c.mid,bloom,unit(i)*0.8),300+i*18);
            }
        }
        for (u,d) in [(0.97,-1.),(0.36,1.)] {
            let x=w*u;
            let pt=|dx:f64,y:f64|(x+dx*d,y);
            g.polygon(&[pt(-7.,76.),pt(-1.,47.),pt(-13.,31.),pt(-3.,16.),pt(20.,6.),pt(4.,28.),
                        pt(12.,41.),pt(21.,24.),pt(61.,20.),pt(29.,31.),pt(9.,49.),pt(9.,76.)],c.near);
            for (i,(dx,y,r)) in [(-20.,13.,31.),(23.,6.,25.),(52.,10.,17.),(74.,6.,10.),(7.,24.,13.),(-39.,35.,12.)].into_iter().enumerate() {
                self.foliage(x+dx*d,y,r,mix(c.mid,bloom,0.32+0.65*unit(i as i32+18)),i as i32*163);
            }
            for i in 0..10 {
                let x0=x+(unit(i*7)-0.31)*147.*d;
                self.foliage(x0,75.,6.+unit(i+243)*7.,mix(bloom,c.near,0.28+unit(i)*0.64),34+i);
            }
        }
    }

    fn tropics(&self) {
        let (g,w,c)=(&self.g,self.w,self.c);
        self.peaks(57.,14.,140.,c.far,52,false);
        self.lake(53.);
        for u in [0.57,0.813] {
            let (x,y)=(u*w,61.);
            let s=if u<0.6 {0.74} else {1.};
            let pt=|a:f64,b:f64|(x+s*a,y+s*b);
            g.polygon(&[pt(-16.,-1.),pt(13.,-1.),pt(8.,3.),pt(-12.,3.)],c.near);
            g.line(pt(0.,-28.),pt(0.,0.),c.near,1.);
            g.polygon(&[pt(-1.,-27.),pt(-1.,-4.),pt(-14.,-4.)],c.sun);
            g.polygon(&[pt(1.,-23.),pt(11.,-5.),pt(1.,-5.)],c.lit);
            g.line(pt(-9.,6.),pt(8.,6.),alpha(c.sun,0.78),0.8);
        }
        self.birds(w*0.53,20.);
        self.birds(w*0.797,16.);
        for (x,dir) in [(w*0.318,1.),(w*0.989,-1.)] {
            g.polygon(&[(x-dir*w*0.18,52.),(x,54.),(x+dir*55.,59.),(x+dir*143.,76.),(x-dir*w*0.18,76.)],c.near);
            for (dx,dy,h) in [(10.,64.,42.),(72.,73.,49.),(131.,78.,30.)] {
                let (x0,y0)=(x+dx*dir,dy);
                let (tx,ty)=(x0+dir*h*0.28,y0-h);
                g.polygon(&[(x0-3.,y0),(x0+0.09*h*dir-2.,y0-h*0.55),(tx-1.,ty),
                           (tx+1.,ty),(x0+0.09*h*dir+2.,y0-h*0.55),(x0+3.,y0)],c.near);
                for j in 0..9 {
                    let a=j as f64*PI/4.5;
                    let (ex,ey)=(h*0.60*a.cos(),h*(0.08+0.36*a.sin()));
                    let mut pts=Vec::new();
                    for k in 0..=14 {
                        let u=k as f64/14.;
                        pts.push((tx+ex*u,ty+ey*u-h*(0.21+0.05*a.sin())*(u*PI).sin()));
                    }
                    let edge=pts.clone();
                    for k in (0..14).rev() {
                        let (xx,yy)=edge[k];
                        let d=if k%3==1 {0.07}else{0.135};
                        pts.push((xx-0.16*ey*(k as f64*PI/14.).sin(), yy+d*h*(k as f64*PI/14.).sin()));
                    }
                    g.polygon(&pts,c.near);
                    if self.neon(){g.lines(&edge,alpha(c.lit,0.54),0.67);}
                }
            }
        }
    }

    fn city(&self) {
        let (g,c,w) = (&self.g,self.c,self.w);
        self.peaks(56.,25.,145.,c.far,799,false);
        self.lake(56.);
        let mut x=w*0.18;
        let mut i=33;
        while x<w {
            let d=5.+unit(i)*16.;
            let h=(7.+unit(i+1).powi(2)*35.)*if (x/w-0.71).abs()<0.094 {0.19} else {1.};
            let y=56.-h;
            let wall=mix(c.mid,c.near,unit(i+2));
            let accent=if i%3==0 {c.sun} else {c.lit};
            g.rect(x,y,d,h,wall);
            g.rect(x+1.,y-2.,d*0.55,3.,wall);
            g.rect(x,y,0.8,h,alpha(accent,0.6));
            if h>24. {
                g.line((x+d*0.37,y),(x+d*0.37,y-6.),wall,1.);
                g.disc(x+d*0.37,y-6.,0.96,c.sun);
                g.rect(x,y,d,1.,accent);
            }
            for j in 0..(d/4.) as i32 {
                for k in 0..((h-2.)/4.) as i32 {
                    let a=unit(i+31*j+67*k);
                    if a>0.47 { g.rect(x+1.+j as f64*4.,y+2.+k as f64*4.,2.,1.3,alpha(accent,a*0.9)); }
                }
            }
            for j in 0..7 {
                g.rect(x+unit(i+8*j)*4.,57.+j as f64*2.2,d*unit(i+3*j),0.85,alpha(accent,0.38-j as f64*0.04));
            }
            i+=17;
            x+=d+1.;
        }
        let tx=w*0.907;
        g.polygon(&[(tx-6.,57.),(tx-1.,16.),(tx,2.),(tx+1.,16.),(tx+6.,57.)],c.near);
        for (y,d) in [(14.,4.),(16.,7.),(19.,5.)] {
            g.rect(tx-d,y,d*2.,1.8,c.near);
            g.line((tx-d,y),(tx+d,y),c.lit,0.9);
        }
        g.halo(tx,4.,8.,c.sun,0.86);
        g.disc(tx,4.,1.4,c.sun);
        let span=w*0.148;
        let a=w*0.617;
        for x in [a,a+span] {
            g.rect(x-2.,25.,4.,35.,c.near);
            g.line((x,26.),(x,58.),c.lit,0.8);
            g.disc(x,25.,1.5,c.sun);
        }
        for i in -10..=28 {
            let u=i as f64/18.;
            let x=a+span*u;
            let y=26.+18.*(1.-(2.*u.rem_euclid(1.)-1.).powi(2));
            g.line((x,y),(x,51.),c.near,0.9);
            if i<28 {
                let next=26.+18.*(1.-(2.*(u+1./18.).rem_euclid(1.)-1.).powi(2));
                g.line((x,y),(x+span/18.,next),c.near,1.9);
            }
            g.disc(x,y,0.94,c.sun);
        }
        g.rect(a-span*0.56,50.,span*2.12,3.1,c.near);
        g.rect(a-span*0.56,50.,span*2.12,0.9,c.lit);
    }

    fn daylight(&self) {
        let (g,c,w) = (&self.g,self.c,self.w);
        for i in 0..15 {
            let x=w*(0.26+unit(i*2+60)*0.75);
            let y=10.+unit(i*2+61)*28.;
            for (dx,r) in [(0.,6.),(8.,11.),(18.,8.),(27.,4.)] {
                g.ellipse(x+dx-r,y-r*0.72,x+dx+r,y+2.,alpha(0xffffff,0.48));
            }
        }
        self.peaks(76.,54.,145.,c.far,159,true);
        self.peaks(77.,36.,104.,c.mid,256,false);
        self.peaks(78.,22.,136.,c.near,277,false);
        self.birds(w*0.548,25.);
        for (u,y,r,col) in [(0.885,19.,7.,0xff955c),(0.475,30.,6.,0x2873c2),(0.803,23.,14.,if self.neon(){0xf43993}else{0x1976d4})] {
            let x=w*u;
            g.line((x-r*0.5,y+r*0.7),(x-r*0.16,y+r*1.41),0x5c4c5c,0.8);
            g.line((x+r*0.5,y+r*0.7),(x+r*0.16,y+r*1.41),0x5c4c5c,0.8);
            g.rect(x-r*0.2,y+r*1.36,r*0.4,r*0.3,0x65464a);
            for (k,color) in [(1.,col),(0.68,0xfff9ef),(0.32,col)] {
                let d=r*k;
                g.ellipse(x-d,y-r,x+d,y+r,color);
                g.polygon(&[(x-d*0.85,y+r*0.52),(x+d*0.85,y+r*0.52),(x+d*0.25,y+r*1.16),(x-d*0.25,y+r*1.16)],color);
            }
            g.ellipse(x-r,y-r,x+r,y+r,alpha(0xffffff,0.08));
        }
    }


}

fn emblem(g:&G, key:&str, x:f64, y:f64, col:u32) {
    let radial=|i:f64,n:f64,r:f64| {
        let a=2.*PI*i/n;
        (x+r*a.sin(),y-r*a.cos())
    };
    match key {
        "ny"|"winter" => for i in 0..6 {
            let t=i as f64;
            g.line((x,y),radial(t,6.,13.),col,1.8);
            for d in [-0.36,0.36] {g.line(radial(t,6.,6.),radial(t+d,6.,10.),col,1.55);}
        },
        "spring" => {
            for i in 0..5 {
                let (a,b)=radial(i as f64,5.,7.6);
                g.ellipse_line(a-3.9,b-3.9,a+3.9,b+3.9,col,1.9);
            }
            g.disc(x,y,2.4,col);
        }
        "summer" => {
            g.ellipse_line(x-6.,y-6.,x+6.,y+6.,col,1.9);
            for i in 0..8 {g.line(radial(i as f64,8.,8.5),radial(i as f64,8.,12.5),col,1.9);}
        }
        "autumn" => {
            let pts=[(-7.,7.),(-8.,1.),(-6.,-5.),(-2.,-8.),(3.,-9.),(9.,-12.),(10.,-4.),(9.,3.),(6.,7.),(1.,9.),(-7.,8.)];
            g.lines(&pts.map(|(a,b)|(x+a,y+b)),col,1.9);
            g.line((x-11.,y+12.),(x+5.,y-5.),col,1.9);
            g.line((x-2.,y+3.),(x+5.,y+2.),col,1.6);
        }
        "light" => {
            g.disc(x-6.,y+2.,5.5,col);
            g.disc(x,y-1.,8.,col);
            g.disc(x+8.,y+3.,4.5,col);
            g.rect(x-6.,y+2.,14.,5.5,col);
        }
        _ => for (i,h) in [8.,15.,22.,12.,7.].iter().enumerate() {
            g.rect(x-11.+i as f64*4.6,y+10.-h,3.3,*h,col);
        },
    }
}

fn heading(b:&Banner,dc:HDC,s:f64,c:Ink,base:u32) {
    let light=crate::theme::is_light(base);
    let ink=if light {0x122b48} else {0xf4f8ff};
    let lit=if light {mix(c.lit,0x062654,0.53)} else {mix(c.lit,0xffffff,0.21)};
    let title=match b.key {
        "ny"=>"С Новым годом", "winter"=>"Зима","spring"=>"Весна","summer"=>"Лето",
        "autumn"=>"Осень","light"=>"Светлая",_=>"Классическая",
    };
    let label=crate::i18n::tr(title);
    let name=match b.style {
        "hud"|"neon"=>label.to_uppercase(),
        "terminal"=>label.to_lowercase(),
        _=>label.into_owned(),
    };
    let x=37.;
    let y=38.;
    let w=b.w as f64/s;
    let g=scaled(dc,s);
    let mut left=70.;
    match b.style {
        "hud" => {
            let corners=[(17.,29.),(17.,18.),(29.,18.)];
            for k in [-1.,1.] {
                for j in [-1.,1.] {
                    g.lines(&corners.map(|(a,d)|(x+(a-x)*k,y+(d-y)*j)),lit,1.6);
                }
            }
            for i in 0..(w/10.) as i32 {
                let px=w-i as f64*10.;
                g.line((px,75.),(px,if i%5==0{69.}else{72.}),alpha(lit,0.52),1.);
            }
            for i in 0..4 {
                let x=18.+i as f64*8.;
                g.line((x,74.),(x+5.,67.),lit,3.);
            }
        }
        "neon" => {
            g.halo(x,y,34.,c.lit,0.28);
            let pink=if light {0x9352c8} else {0xff48db};
            g.lines(&[(16.,43.),(16.,25.),(28.,16.),(45.,16.)],alpha(lit,0.88),1.35);
            g.lines(&[(58.,33.),(58.,51.),(46.,60.),(29.,60.)],pink,1.35);
            g.line((0.,75.),(w,75.),alpha(pink,0.72),1.55);
            g.line((0.,75.),(135.,75.),lit,1.55);
        }
        "terminal" => {
            for (i,h) in [0.,1.,2.,1.,0.].iter().enumerate() {
                g.rect(19.+h*4.,28.+i as f64*4.,4.,4.,lit);
            }
            left=43.;
        }
        _ => {
            g.disc(x,y,21.,alpha(lit,0.105));
            g.ellipse_line(x-21.,y-21.,x+21.,y+21.,alpha(lit,0.31),1.1);
        }
    }
    if b.style!="terminal" {emblem(&g,b.key,x,y,lit);}
    g.line((0.,75.6),(w,75.6),alpha(lit,0.32),0.8);
    drop(g);
    let face=crate::util::w(crate::style::face(true));
    let txt=crate::util::w(&name);
    let size=if b.style=="graphite" {21.} else {20.};
    let rgb=|v:u32| (v&0xff00)|(v>>16)|((v&255)<<16);
    unsafe {
        let f=CreateFontW(-((size*s).round() as i32),0,0,0,crate::style::weight(true),0,0,0,1,0,0,4,0,face.as_ptr());
        let old=SelectObject(dc,f);
        SetBkMode(dc,TRANSPARENT as i32);
        let len=(txt.len()-1) as i32;
        let mut sz=std::mem::zeroed();
        GetTextExtentPoint32W(dc,txt.as_ptr(),len,&mut sz);
        let tx=(left*s).round() as i32;
        let ty=(b.h-sz.cy)/2;
        SetTextColor(dc,rgb(ink));
        TextOutW(dc,tx,ty,txt.as_ptr(),len);
        SelectObject(dc,old);
        DeleteObject(f);
        let end=left+sz.cx as f64/s;
        let g=scaled(dc,s);
        match b.style {
            "terminal"=>g.rect(end+4.,46.,11.,2.7,lit),
            "neon"=> {
                g.line((left,56.),(left+25.,56.),lit,1.6);
                g.line((left+29.,56.),(end,56.),alpha(lit,0.35),0.9);
            }
            "hud"=> for i in 0..3 {
                let x=end+11.+6.*i as f64;
                g.line((x,43.),(x+5.,33.),alpha(lit,1.-0.25*i as f64),2.5);
            }
            _=>{}
        }
    }
}

pub(super) fn paint(b:&Banner, dc:HDC)->HBITMAP {
    let s=b.h as f64/HEIGHT;
    let w=b.w as f64/s;
    let c=inks(b);
    let base=mix(b.bg,c.sky,0.20);
    unsafe {
        let mut bi:BITMAPINFO=std::mem::zeroed();
        bi.bmiHeader.biSize=std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth=b.w;
        bi.bmiHeader.biHeight=-b.h;
        bi.bmiHeader.biPlanes=1;
        bi.bmiHeader.biBitCount=32;
        let mut bits=std::ptr::null_mut();
        let bmp=CreateDIBSection(dc,&bi,DIB_RGB_COLORS,&mut bits,std::ptr::null_mut(),0);
        if bmp.is_null() {return bmp;}
        let old=SelectObject(dc,bmp);
        let a=Art{b,c,w,g:scaled(dc,s)};
        let len=b.w as usize*b.h as usize;
        a.sky(std::slice::from_raw_parts_mut(bits.cast::<u32>(),len));
        a.sky_details();
        match b.key {
            "ny"|"winter"=>a.snowy(b.key=="ny"),
            "spring"|"autumn"=>a.orchard(b.key=="spring"),
            "summer"=>a.tropics(),
            "light"=>a.daylight(),
            _=>a.city(),
        }
        drop(a);
        GdiFlush();
        // Увеличиваем пиксели только на пейзаже. Шрифт остаётся в полном разрешении.
        let data=std::slice::from_raw_parts_mut(bits.cast::<u32>(),len);
        let step=if b.style=="terminal"{(1.8*s).round().max(2.) as usize}else{1};
        let width=b.w as usize;
        let edge=(w*0.17).max(232.);
        for x in (0..width).rev() {
            let a=fade((x as f64/s-edge)/(w*0.24));
            for y in (0..b.h as usize).rev() {
                let raw=data[(y-y%step)*width+x-x%step];
                let mut bg=mix(base,raw,a);
                if step>1 && y%step==0 {bg=mix(bg,c.near,0.12*a);}
                data[y*width+x]=bg;
            }
        }
        heading(b,dc,s,c,base);
        SelectObject(dc,old);
        bmp
    }
}

pub(super) fn particles(b:&Banner,dc:HDC) {
    if !matches!(b.key,"ny"|"winter"|"spring"|"summer"|"autumn") {return;}
    let s=b.h as f64/HEIGHT;
    let w=b.w as f64/s;
    let g=scaled(dc,s);
    if g.0.is_null() {return;}
    unsafe {gp::GdipSetClipRect(g.0,0.,0.,w as f32,HEIGHT as f32,gp::CombineModeIntersect);}
    let c=inks(b);
    let t=b.time;
    for i in 0..32 {
        let k=i*7+856;
        let p=unit(k+1);
        let x=w*(0.33+unit(k)*0.68)+7.*(t*0.74+p*17.).sin();
        let y=(unit(k+2)*84.+t*(3.+p*6.)).rem_euclid(84.)-4.;
        let col=alpha(0xffffff,0.45+0.48*p);
        match b.key {
            "ny"|"winter"=>g.disc(x,y,0.59+p*0.89,col),
            "spring"|"autumn" if i<19=>{
                let d=1.6+1.4*(t*0.9+p*12.).sin();
                let leaf=if b.key=="spring" {0xffcfde}else{0xffaf43};
                g.polygon(&[(x-d,y+1.),(x-0.6,y-1.2),(x+d,y-1.),(x+0.6,y+1.2)],alpha(leaf,0.85));
            }
            "summer"=>{
                let y=56.+unit(k+2)*18.;
                let len=3.+6.*p;
                g.line((x,y),(x+len,y),alpha(c.sun,0.37+0.23*(t*1.1+p*23.).cos()),1.);
            }
            _=>{}
        }
    }
}
