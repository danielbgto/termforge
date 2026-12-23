// Pictures on the RDP clipboard. Windows uses a device independent bitmap (DIB):
// a BMP file without its first 14 bytes. Everything here comes from a remote
// computer, so check each size before use.

pub const LIMIT:usize=64*1024*1024;
const SIDE:usize=16384;

pub struct Picture {pub width:i32,pub height:i32,pub bgra:Vec<u8>}

fn u16_at(d:&[u8],i:usize)->Option<u32> {Some(u16::from_le_bytes(d.get(i..i+2)?.try_into().ok()?) as u32)}
fn u32_at(d:&[u8],i:usize)->Option<u32> {Some(u32::from_le_bytes(d.get(i..i+4)?.try_into().ok()?))}

// One colour channel of a pixel, scaled to eight bits.
fn channel(pixel:u32,mask:u32)->u8 {
    if mask==0 {return 0;}
    let v=(pixel&mask)>>mask.trailing_zeros();
    let max=mask>>mask.trailing_zeros();
    (v as u64*255/max as u64) as u8
}

pub fn decode(d:&[u8])->Option<Picture> {
    let head=u32_at(d,0)? as usize;
    if !(40..=1024).contains(&head) {return None;}
    let width=usize::try_from(u32_at(d,4)? as i32).ok()?;
    let tall=u32_at(d,8)? as i32;
    let height=tall.unsigned_abs() as usize;
    let (bits,packing,used)=(u16_at(d,14)? as usize,u32_at(d,16)?,u32_at(d,32)? as usize);
    if width==0 || height==0 || width>SIDE || height>SIDE || width*height*4>LIMIT*2 {return None;}
    let mut start=head;
    let mut masks=match (bits,packing) {
        (16,0)=>[0x7c00,0x3e0,0x1f,0],
        (32,0)=>[0xff0000,0xff00,0xff,0],
        (16|32,3)=>{
            // The masks follow a 40 byte header. Longer headers contain them.
            if head<52 {start+=12;}
            let alpha=if head>=56 {u32_at(d,52)?} else {0};
            [u32_at(d,40)?,u32_at(d,44)?,u32_at(d,48)?,alpha]
        }
        (1|4|8|24,0)=>[0;4],
        _=>return None
    };
    let colours=if bits<=8 {if used==0 {1<<bits} else {used.min(256)}} else {used.min(256)};
    let palette=d.get(start..start+colours*4)?;
    start+=colours*4;
    let stride=(width*bits).div_ceil(32)*4;
    let rows=d.get(start..start.checked_add(stride*height)?)?;
    // Many programs leave the fourth byte empty. Then the picture is opaque.
    if masks[3]!=0 && bits==32 && !rows.chunks_exact(4).any(|p|u32::from_le_bytes([p[0],p[1],p[2],p[3]])&masks[3]!=0) {masks[3]=0;}
    let mut bgra=Vec::with_capacity(width*height*4);
    for y in 0..height {
        let row=&rows[if tall<0 {y} else {height-1-y}*stride..][..stride];
        match bits {
            24=>for p in row[..width*3].chunks_exact(3) {bgra.extend_from_slice(&[p[0],p[1],p[2],255]);},
            32 if packing==0=>for p in row.chunks_exact(4) {bgra.extend_from_slice(&[p[0],p[1],p[2],255]);},
            16|32=>for x in 0..width {
                let p=if bits==16 {u16_at(row,x*2)?} else {u32_at(row,x*4)?};
                let alpha=if masks[3]==0 {255} else {channel(p,masks[3])};
                bgra.extend_from_slice(&[channel(p,masks[2]),channel(p,masks[1]),channel(p,masks[0]),alpha]);
            },
            _=>for x in 0..width {
                let i=row[x*bits/8]>>(8-bits-x*bits%8)&((1u16<<bits)-1) as u8;
                let p=palette.get(i as usize*4..i as usize*4+3).unwrap_or(&[0,0,0]);
                bgra.extend_from_slice(&[p[0],p[1],p[2],255]);
            }
        }
    }
    Some(Picture{width:width as i32,height:height as i32,bgra})
}

// 24 bits without transparency: the form that every Windows program reads.
// Transparent parts become white, as on paper.
pub fn encode(width:usize,height:usize,bgra:&[u8],pitch:usize)->Option<Vec<u8>> {
    let stride=(width*3).div_ceil(4)*4;
    if width==0 || height==0 || width>SIDE || height>SIDE || pitch<width*4 ||
        bgra.len()<pitch*(height-1)+width*4 || 40+stride*height>LIMIT {return None;}
    let mut out=Vec::with_capacity(40+stride*height);
    for v in [40,width as u32,height as u32,1|24<<16,0,(stride*height) as u32,3780,3780,0,0] {out.extend(v.to_le_bytes());}
    for y in (0..height).rev() {
        for p in bgra[y*pitch..][..width*4].chunks_exact(4) {
            let a=p[3] as u32;
            for c in &p[..3] {out.push(((*c as u32*a+255*(255-a)+127)/255) as u8);}
        }
        out.resize(out.len()+stride-width*3,0);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn header(w:i32,h:i32,bits:u32,packing:u32,used:u32)->Vec<u8> {
        [40,w as u32,h as u32,1|bits<<16,packing,0,0,0,used,0].iter().flat_map(|v:&u32|v.to_le_bytes()).collect()
    }
    #[test]
    fn round_trip_and_transparency() {
        // Three by two, so that rows need padding.
        let px=[1,2,3,255, 4,5,6,255, 7,8,9,255, 10,11,12,255, 13,14,15,255, 0,0,0,0];
        let dib=encode(3,2,&px,12).unwrap();
        assert_eq!(dib.len(),40+12*2);
        let p=decode(&dib).unwrap();
        assert_eq!((p.width,p.height),(3,2));
        assert_eq!(p.bgra[..20],px[..20]);
        assert_eq!(p.bgra[20..],[255,255,255,255]);
    }
    #[test]
    fn windows_variants() {
        let mut d=header(1,-2,32,0,0);
        d.extend([1,2,3,0, 4,5,6,0]);
        assert_eq!(decode(&d).unwrap().bgra,[1,2,3,255,4,5,6,255]);
        let mut d=header(1,1,16,3,0);
        for m in [0xf800u32,0x7e0,0x1f] {d.extend(m.to_le_bytes());}
        d.extend([0,0xf8,0,0]);
        assert_eq!(decode(&d).unwrap().bgra,[0,0,255,255]);
        let mut d=header(2,1,1,0,2);
        d.extend([9,9,9,0, 200,100,50,0, 0b0100_0000,0,0,0]);
        assert_eq!(decode(&d).unwrap().bgra,[9,9,9,255,200,100,50,255]);
        let mut d=header(2,1,4,0,0);
        d.extend((0..16u8).flat_map(|i|[i,i,i,0]));
        d.extend([0x3f,0,0,0]);
        assert_eq!(decode(&d).unwrap().bgra,[3,3,3,255,15,15,15,255]);
    }
    #[test]
    fn bad_input_is_refused() {
        let good=encode(8,8,&[7;256],32).unwrap();
        for n in 0..good.len() {assert!(decode(&good[..n]).is_none());}
        for (w,h,bits,packing) in [(0,1,24,0),(-5,1,24,0),(1,i32::MIN,24,0),(i32::MAX,i32::MAX,32,0),(1,1,24,1),(1,1,7,0),(1,1,32,5)] {
            let mut d=header(w,h,bits,packing,u32::MAX);
            d.extend([0;2048]);
            assert!(decode(&d).is_none(),"{w} {h} {bits} {packing}");
        }
        let mut d=header(4,4,8,0,0);
        d[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode(&d).is_none());
        assert!(encode(4,4,&[0;10],16).is_none());
        assert!(encode(SIDE,SIDE,&[],SIDE*4).is_none());
    }
}
