#pragma once
#include <errno.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <sys/socket.h>
#include "rdp_input.h"

#define MAX_TEXT (1024u * 1024u)
#define MAX_PICTURE (64u * 1024u * 1024u) /* same as LIMIT in picture.rs */
#define TF_PICTURE 16u
#define TF_CURSOR 32u

static int tf_write(int fd,const uint8_t* buf,size_t len)
{
    while (len) {
        ssize_t n=send(fd,buf,len,MSG_NOSIGNAL);
        if (n<0 && errno==EINTR) continue;
        if (n<=0) return 0;
        buf+=n;
        len-=(size_t)n;
    }
    return 1;
}

// Changed parts of the picture. Close ones become one part, and so do all if there
// are too many.
#define TF_PARTS 16
#define TF_NEAR 16
typedef struct {int x,y,w,h;} TfPart;
typedef struct {TfPart part[TF_PARTS]; unsigned count;} TfParts;

static TfPart tf_union(TfPart a,TfPart b)
{
    int x=a.x<b.x ? a.x:b.x,y=a.y<b.y ? a.y:b.y;
    int r=a.x+a.w>b.x+b.w ? a.x+a.w:b.x+b.w,d=a.y+a.h>b.y+b.h ? a.y+a.h:b.y+b.h;
    return (TfPart){x,y,r-x,d-y};
}
static void tf_add(TfParts* p,TfPart n)
{
    if (n.w<=0 || n.h<=0) return;
    for (unsigned i=0;i<p->count;) {
        TfPart o=p->part[i];
        int apart=n.x>o.x+o.w+TF_NEAR || o.x>n.x+n.w+TF_NEAR || n.y>o.y+o.h+TF_NEAR || o.y>n.y+n.h+TF_NEAR;
        if (apart && p->count<TF_PARTS) {i++; continue;}
        // The larger part can reach others, so start again.
        n=tf_union(n,o);
        p->part[i]=p->part[--p->count];
        i=0;
    }
    p->part[p->count++]=n;
}

// Collects small rows, so that one part does not need a call for each of them.
typedef struct {int fd; size_t used; uint8_t data[64*1024];} TfBuffer;
static int tf_flush(TfBuffer* b)
{
    size_t n=b->used;
    b->used=0;
    return tf_write(b->fd,b->data,n);
}
static int tf_put(TfBuffer* b,const uint8_t* data,size_t n)
{
    if (b->used+n>sizeof(b->data) && !tf_flush(b)) return 0;
    if (n>sizeof(b->data)) return tf_write(b->fd,data,n);
    if (n) memcpy(b->data+b->used,data,n);
    b->used+=n;
    return 1;
}

// Nine bytes, followed by the optional changed parts of the picture and clipboard
// data: UTF-16LE text, or a Windows DIB with TF_PICTURE. TF_CURSOR adds tf_cursor.
// Two bytes tell the number of parts. Each has eight bytes for its place and size
// and then packed BGRX rows. Metadata is big endian. Never send padding from the
// GDI buffer.
static int tf_frame(int fd,unsigned w,unsigned h,const uint8_t* pixels,size_t stride,
                    const TfParts* parts,unsigned status,const uint8_t* text,uint32_t n)
{
    int picture=(status & TF_PICTURE)!=0;
    unsigned count=pixels && parts ? parts->count:0;
    if (!tf_dimensions(w,h) || (count && stride<w*4) || n>(picture ? MAX_PICTURE:MAX_TEXT) ||
        (!picture && (n&1)) || (n && !text) || (picture && !n) || count>TF_PARTS) return 0;
    for (unsigned i=0;i<count;i++) {
        TfPart p=parts->part[i];
        if (p.x<0 || p.y<0 || p.w<1 || p.h<1 || p.x+p.w>(int)w || p.y+p.h>(int)h) return 0;
    }
    static TfBuffer out;
    out.fd=fd;
    out.used=0;
    uint8_t header[9]={(status & (12u|TF_PICTURE|TF_CURSOR)) | (count ? 1:0) | (n ? 2:0),
                       w>>8,w,h>>8,h,n>>24,n>>16,n>>8,n};
    if (!tf_put(&out,header,sizeof(header))) return 0;
    if (count) {
        uint8_t many[2]={count>>8,count};
        if (!tf_put(&out,many,2)) return 0;
    }
    for (unsigned i=0;i<count;i++) {
        TfPart p=parts->part[i];
        uint8_t place[8]={p.x>>8,p.x,p.y>>8,p.y,p.w>>8,p.w,p.h>>8,p.h};
        if (!tf_put(&out,place,sizeof(place))) return 0;
        for (int y=0;y<p.h;y++)
            if (!tf_put(&out,pixels+(size_t)(p.y+y)*stride+(size_t)p.x*4,(size_t)p.w*4)) return 0;
    }
    return tf_flush(&out) && tf_write(fd,text,n);
}

// Pointer shape: size, hot spot and BGRA pixels. A size of zero stands for the
// normal pointer, or for a hidden one when x is 1.
static int tf_cursor(int fd,unsigned w,unsigned h,unsigned x,unsigned y,const uint8_t* pixels)
{
    if (w>384 || h>384 || !w!=!h || (w && !pixels)) return 0;
    uint8_t header[8]={w>>8,w,h>>8,h,x>>8,x,y>>8,y};
    return tf_write(fd,header,sizeof(header)) && tf_write(fd,pixels,(size_t)w*h*4);
}
