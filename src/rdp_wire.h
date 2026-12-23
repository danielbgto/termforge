#pragma once
#include <errno.h>
#include <stddef.h>
#include <stdint.h>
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

// Nine bytes, followed by an optional packed BGRX image and clipboard data:
// UTF-16LE text, or a Windows DIB with TF_PICTURE. TF_CURSOR adds tf_cursor.
// Metadata is big endian. Never send padding from the GDI buffer.
static int tf_frame(int fd,unsigned w,unsigned h,const uint8_t* pixels,
                    size_t stride,unsigned status,const uint8_t* text,uint32_t n)
{
    int picture=(status & TF_PICTURE)!=0;
    if (!tf_dimensions(w,h) || (pixels && stride<w*4) || n>(picture ? MAX_PICTURE:MAX_TEXT) ||
        (!picture && (n&1)) || (n && !text) || (picture && !n)) return 0;
    uint8_t header[9]={(status & (12u|TF_PICTURE|TF_CURSOR)) | (pixels ? 1:0) | (n ? 2:0),
                       w>>8,w,h>>8,h,n>>24,n>>16,n>>8,n};
    if (!tf_write(fd,header,sizeof(header))) return 0;
    if (pixels) {
        if (stride==w*4) {
            if (!tf_write(fd,pixels,stride*h)) return 0;
        } else {
            for (unsigned y=0;y<h;y++)
                if (!tf_write(fd,pixels+y*stride,w*4)) return 0;
        }
    }
    return tf_write(fd,text,n);
}

// Pointer shape: size, hot spot and BGRA pixels. A size of zero stands for the
// normal pointer, or for a hidden one when x is 1.
static int tf_cursor(int fd,unsigned w,unsigned h,unsigned x,unsigned y,const uint8_t* pixels)
{
    if (w>384 || h>384 || !w!=!h || (w && !pixels)) return 0;
    uint8_t header[8]={w>>8,w,h>>8,h,x>>8,x,y>>8,y};
    return tf_write(fd,header,sizeof(header)) && tf_write(fd,pixels,(size_t)w*h*4);
}
