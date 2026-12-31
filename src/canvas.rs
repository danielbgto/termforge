// The picture of a remote desktop. It consists of tiles. GTK and the graphics card
// only have work with those that changed, for example around a text cursor.
use gtk::{gdk,glib,graphene,gsk,prelude::*,subclass::prelude::*};
use std::cell::{Cell,RefCell};

pub const TILE:i32=256;
// Number, column and row of the tiles that a rectangle touches.
pub fn touched(width:i32,x:i32,y:i32,w:i32,h:i32)->impl Iterator<Item=(usize,i32,i32)> {
    let columns=(width+TILE-1)/TILE;
    (y/TILE..=(y+h-1)/TILE).flat_map(move |r|(x/TILE..=(x+w-1)/TILE).map(move |c|((r*columns+c) as usize,c,r)))
}

mod imp {
    use super::*;
    #[derive(Default)]
    pub struct Canvas {
        pub size:Cell<(i32,i32)>,
        pub tiles:RefCell<Vec<Option<gdk::Texture>>>,
        pub resized:RefCell<Option<Box<dyn Fn(i32,i32)>>>,
        last:Cell<(i32,i32)>,
    }
    #[glib::object_subclass]
    impl ObjectSubclass for Canvas {
        const NAME:&'static str="TermForgeCanvas";
        type Type=super::Canvas;
        type ParentType=gtk::Widget;
    }
    impl ObjectImpl for Canvas {}
    impl WidgetImpl for Canvas {
        fn size_allocate(&self,w:i32,h:i32,baseline:i32) {
            self.parent_size_allocate(w,h,baseline);
            if self.last.replace((w,h))==(w,h) {return;}
            if let Some(f)=self.resized.borrow().as_ref() {f(w,h);}
        }
        fn snapshot(&self,snapshot:&gtk::Snapshot) {
            let me=self.obj();
            snapshot.append_color(&gdk::RGBA::BLACK,&graphene::Rect::new(0.,0.,me.width() as f32,me.height() as f32));
            let (width,height)=self.size.get();
            if width==0 {return;}
            let (left,top,k)=me.place();
            // All edges are on whole pixels of the screen. Otherwise a thin line would
            // show between two tiles of a scaled picture.
            let native=me.native();
            let scale=native.as_ref().and_then(|n|n.surface()).map_or(1.,|s|s.scale());
            let start=native.and_then(|n|me.compute_point(&n,&graphene::Point::zero())).unwrap_or_else(graphene::Point::zero);
            let edge=|start:f32,offset:f64,at:i32| {
                let start=f64::from(start);
                (((start+offset+f64::from(at)*k)*scale).round()/scale-start) as f32
            };
            let filter=if k*scale<0.75 {gsk::ScalingFilter::Trilinear} else {gsk::ScalingFilter::Linear};
            let tiles=self.tiles.borrow();
            for (i,column,row) in touched(width,0,0,width,height) {
                let Some(Some(tile))=tiles.get(i) else {continue};
                let (x,y)=(column*TILE,row*TILE);
                let (x0,x1)=(edge(start.x(),left,x),edge(start.x(),left,x+tile.width()));
                let (y0,y1)=(edge(start.y(),top,y),edge(start.y(),top,y+tile.height()));
                snapshot.append_scaled_texture(tile,filter,&graphene::Rect::new(x0,y0,x1-x0,y1-y0));
            }
        }
    }
}
glib::wrapper! {
    pub struct Canvas(ObjectSubclass<imp::Canvas>) @extends gtk::Widget,
        @implements gtk::Accessible,gtk::Buildable,gtk::ConstraintTarget;
}
impl Canvas {
    pub fn new()->Self {glib::Object::builder().property("focusable",true).property("hexpand",true).property("vexpand",true).build()}
    pub fn on_resize(&self,f:impl Fn(i32,i32)+'static) {self.imp().resized.replace(Some(Box::new(f)));}
    pub fn filled(&self)->bool {self.imp().size.get().0>0}
    pub fn size(&self)->(i32,i32) {self.imp().size.get()}
    pub fn clear(&self) {
        self.imp().size.set((0,0));
        self.imp().tiles.take();
        self.queue_draw();
    }
    pub fn update(&self,size:(i32,i32),new:Vec<(usize,gdk::Texture)>) {
        let imp=self.imp();
        if imp.size.replace(size)!=size {imp.tiles.take();}
        let mut tiles=imp.tiles.borrow_mut();
        for (i,tile) in new {
            if tiles.len()<=i {tiles.resize(i+1,None);}
            tiles[i]=Some(tile);
        }
        drop(tiles);
        self.queue_draw();
    }
    // The desktop fills the widget as far as its shape allows: left, top and scale.
    pub fn place(&self)->(f64,f64,f64) {
        let (w,h)=(f64::from(self.width()),f64::from(self.height()));
        let (width,height)=self.size();
        let (width,height)=(f64::from(width.max(1)),f64::from(height.max(1)));
        let scale=(w/width).min(h/height).max(0.001);
        ((w-scale*width)/2.,(h-scale*height)/2.,scale)
    }
}

#[test]
fn tiles_of_a_change() {
    let all=|w,x,y,pw,ph|touched(w,x,y,pw,ph).map(|t|t.0).collect::<Vec<_>>();
    assert_eq!(all(1280,0,0,1280,720).len(),15);
    assert_eq!(all(1280,0,0,1,1),[0]);
    assert_eq!(all(1280,255,255,2,2),[0,1,5,6]);
    assert_eq!(all(1300,1280,256,20,10),[11]);
}
