#define _GNU_SOURCE // POLLRDHUP
// One FreeRDP 3 context per worker process. GTK owns the window and clipboard.
// stdin stays on the VTE console for FreeRDP authentication and trust prompts.
#include <freerdp/client.h>
#include <freerdp/client/disp.h>
#include <freerdp/client/cliprdr.h>
#include <freerdp/gdi/gdi.h>
#include <freerdp/input.h>
#include <freerdp/update.h>
#include <freerdp/settings.h>
#include <freerdp/codec/color.h>
#include <freerdp/graphics.h>
#include <freerdp/error.h>
#include <winpr/synch.h>
#include <errno.h>
#include <poll.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>
#include "rdp_wire.h"

#define TEXT_FORMAT 13u /* CF_UNICODETEXT */
#define PICTURE_FORMAT 8u /* CF_DIB */
typedef struct {
    rdpPointer base;
    BYTE* pixels;
} Pointer;
typedef struct {
    rdpClientContext common;
    BOOL caps, dynamic, share;
    BOOL asked_frame; // The window waits for the next change
    TfParts parts; // What changed since the last picture
    HANDLE news; // Another thread has something for the window
    BOOL broken; // Sending input failed
    BOOL ready, requested, again; // Clipboard: server started, asked, ask again
    UINT32 offered,wanted,local_kind,remote_kind; // Format, or 0
    time_t asked;
    BOOL keys[256], buttons[4];
    unsigned x,y,width,height;
    DispClientContext* disp;
    CliprdrClientContext* clip;
    BYTE *local,*remote;
    UINT32 local_size,remote_size;
    BYTE status;
    BOOL cursor; // A pointer shape waits for the next frame
    unsigned cursor_w,cursor_h,cursor_x,cursor_y;
    BYTE* cursor_pixels;
    int fd;
} View;

static pthread_mutex_t lock=PTHREAD_MUTEX_INITIALIZER;

// Call with the lock held. The session loop then answers the window.
static void tell(View* v,BYTE status)
{
    v->status=status;
    SetEvent(v->news);
}

static UINT advertise(View* v)
{
    CLIPRDR_FORMAT format={0};
    format.formatId=v->local_kind;
    CLIPRDR_FORMAT_LIST list={0};
    list.common.msgType=CB_FORMAT_LIST;
    list.numFormats=v->local ? 1 : 0;
    list.formats=&format;
    return v->clip->ClientFormatList(v->clip,&list);
}

// Call with the lock held. One request at a time. A newer copy on the server
// while data is on its way is asked for afterwards.
static BOOL request(View* v)
{
    if (!v->clip || !v->ready || !v->offered) return FALSE;
    if (v->requested && time(NULL)-v->asked<15) {v->again=TRUE; return TRUE;}
    CLIPRDR_FORMAT_DATA_REQUEST req={0};
    req.common.msgType=CB_FORMAT_DATA_REQUEST;
    req.requestedFormatId=v->wanted=v->offered;
    v->again=FALSE;
    v->requested=!v->clip->ClientFormatDataRequest(v->clip,&req);
    v->asked=time(NULL);
    return v->requested;
}

static UINT clip_ready(CliprdrClientContext* c,const CLIPRDR_MONITOR_READY* msg)
{
    (void)msg;
    CLIPRDR_GENERAL_CAPABILITY_SET general={0};
    general.capabilitySetType=CB_CAPSTYPE_GENERAL;
    general.capabilitySetLength=CB_CAPSTYPE_GENERAL_LEN;
    general.version=CB_CAPS_VERSION_2;
    general.generalFlags=CB_USE_LONG_FORMAT_NAMES;
    CLIPRDR_CAPABILITIES caps={0};
    caps.common.msgType=CB_CLIP_CAPS;
    caps.cCapabilitiesSets=1;
    caps.capabilitySets=(CLIPRDR_CAPABILITY_SET*)&general;
    UINT rc=c->ClientCapabilities(c,&caps);
    if (rc) return rc;
    View* v=c->custom;
    pthread_mutex_lock(&lock);
    v->ready=TRUE;
    rc=advertise(v);
    pthread_mutex_unlock(&lock);
    fprintf(stderr,"Shared clipboard ready.\n");
    return rc;
}

static UINT capabilities(CliprdrClientContext* c,const CLIPRDR_CAPABILITIES* caps)
{
    (void)c; (void)caps;
    return 0;
}

static UINT acknowledged(CliprdrClientContext* c,const CLIPRDR_FORMAT_LIST_RESPONSE* reply)
{
    if (reply->common.msgFlags & CB_RESPONSE_FAIL) {
        pthread_mutex_lock(&lock);
        tell(c->custom,4);
        pthread_mutex_unlock(&lock);
    }
    return 0;
}

static UINT formats(CliprdrClientContext* c,const CLIPRDR_FORMAT_LIST* list)
{
    View* v=c->custom;
    pthread_mutex_lock(&lock);
    v->offered=0;
    // Office programs offer a picture of every copied text. Prefer the text.
    for (UINT32 i=0;i<list->numFormats;i++) switch (list->formats[i].formatId) {
        // Windows converts its other text and bitmap formats on request.
        case TEXT_FORMAT: case CF_TEXT: case CF_OEMTEXT: v->offered=TEXT_FORMAT; break;
        case PICTURE_FORMAT: case CF_DIBV5: case CF_BITMAP:
            if (!v->offered) v->offered=PICTURE_FORMAT;
            break;
    }
    free(v->local); v->local=NULL; v->local_size=0;
    pthread_mutex_unlock(&lock);
    CLIPRDR_FORMAT_LIST_RESPONSE ack={0};
    ack.common.msgType=CB_FORMAT_LIST_RESPONSE;
    ack.common.msgFlags=CB_RESPONSE_OK;
    UINT rc=c->ClientFormatListResponse(c,&ack);
    // Fetch it as soon as it is copied there. GTK decides whether to use it.
    pthread_mutex_lock(&lock);
    if (!rc) request(v);
    pthread_mutex_unlock(&lock);
    return rc;
}

static UINT give_text(CliprdrClientContext* c,const CLIPRDR_FORMAT_DATA_REQUEST* req)
{
    View* v=c->custom;
    CLIPRDR_FORMAT_DATA_RESPONSE reply={0};
    reply.common.msgType=CB_FORMAT_DATA_RESPONSE;
    reply.common.msgFlags=CB_RESPONSE_FAIL;
    pthread_mutex_lock(&lock);
    if (v->local && req->requestedFormatId==v->local_kind) {
        reply.common.msgFlags=CB_RESPONSE_OK;
        reply.common.dataLen=v->local_size;
        reply.requestedFormatData=v->local;
    }
    UINT rc=c->ClientFormatDataResponse(c,&reply);
    pthread_mutex_unlock(&lock);
    return rc;
}

static UINT take_text(CliprdrClientContext* c,const CLIPRDR_FORMAT_DATA_RESPONSE* reply)
{
    View* v=c->custom;
    UINT32 n=reply->common.dataLen;
    pthread_mutex_lock(&lock);
    if (v->requested) {
        v->requested=FALSE;
        tell(v,4);
        if ((reply->common.msgFlags & CB_RESPONSE_OK) && reply->requestedFormatData &&
            (v->wanted==TEXT_FORMAT ? n>=2 && !(n&1) && n<=MAX_TEXT : n>40 && n<=MAX_PICTURE)) {
            BYTE* copy=malloc(n);
            if (copy) {
                memcpy(copy,reply->requestedFormatData,n);
                free(v->remote); v->remote=copy; v->remote_size=n; v->remote_kind=v->wanted; v->status=2;
            }
        }
        if (v->again) request(v);
    }
    pthread_mutex_unlock(&lock);
    return 0;
}

static UINT display_caps(DispClientContext* disp,UINT32 monitors,UINT32 a,UINT32 b)
{
    (void)a; (void)b;
    pthread_mutex_lock(&lock);
    ((View*)disp->custom)->caps=monitors>0;
    pthread_mutex_unlock(&lock);
    return 0;
}

static void connected(void* ctx,const ChannelConnectedEventArgs* e)
{
    View* v=ctx;
    if (!strcmp(e->name,DISP_DVC_CHANNEL_NAME) && v->dynamic && e->pInterface) {
        DispClientContext* d=e->pInterface;
        pthread_mutex_lock(&lock);
        v->disp=d; d->custom=v; d->DisplayControlCaps=display_caps;
        pthread_mutex_unlock(&lock);
    } else if (!strcmp(e->name,CLIPRDR_SVC_CHANNEL_NAME) && v->share && e->pInterface) {
        CliprdrClientContext* c=e->pInterface;
        pthread_mutex_lock(&lock);
        v->clip=c; c->custom=v; c->MonitorReady=clip_ready;
        c->ServerCapabilities=capabilities;
        c->ServerFormatListResponse=acknowledged;
        c->ServerFormatList=formats;
        c->ServerFormatDataRequest=give_text;
        c->ServerFormatDataResponse=take_text;
        pthread_mutex_unlock(&lock);
    } else freerdp_client_OnChannelConnectedEventHandler(ctx,e);
}

static void disconnected(void* ctx,const ChannelDisconnectedEventArgs* e)
{
    View* v=ctx;
    pthread_mutex_lock(&lock);
    if (v->disp && e->pInterface==v->disp) {v->disp=NULL; v->caps=FALSE;}
    else if (v->clip && e->pInterface==v->clip) {
        v->clip=NULL; v->ready=FALSE; v->offered=0; v->requested=FALSE; v->again=FALSE;
        free(v->local); v->local=NULL; v->local_size=0;
    } else {
        pthread_mutex_unlock(&lock);
        freerdp_client_OnChannelDisconnectedEventHandler(ctx,e);
        return;
    }
    pthread_mutex_unlock(&lock);
}

static BOOL begin_paint(rdpContext* c)
{
    HGDI_WND w=c->gdi->primary->hdc->hwnd;
    w->invalid->null=TRUE;
    w->ninvalid=0;
    return TRUE;
}

// The whole picture is new.
static void all_new(View* v)
{
    rdpGdi* g=v->common.context.gdi;
    v->parts.count=0;
    if (g) tf_add(&v->parts,(TfPart){0,0,g->width,g->height});
}

static BOOL end_paint(rdpContext* c)
{
    HGDI_WND w=c->gdi->primary->hdc->hwnd;
    if (w->invalid->null) return TRUE;
    int one=w->ninvalid<1 || w->ninvalid>TF_PARTS*4;
    for (int i=0;i<(one ? 1:w->ninvalid);i++) {
        HGDI_RGN r=one ? w->invalid:&w->cinvalid[i];
        int left=r->x<0 ? 0:r->x,top=r->y<0 ? 0:r->y,right=r->x+r->w,bottom=r->y+r->h;
        if (right>c->gdi->width) right=c->gdi->width;
        if (bottom>c->gdi->height) bottom=c->gdi->height;
        tf_add(&((View*)c)->parts,(TfPart){left,top,right-left,bottom-top});
    }
    return TRUE;
}

static void show_cursor(View* v,unsigned w,unsigned h,unsigned x,unsigned y,const BYTE* pixels)
{
    BYTE* copy=NULL;
    if (w && h && pixels) {
        copy=malloc((size_t)w*h*4);
        if (!copy) return;
        memcpy(copy,pixels,(size_t)w*h*4);
    } else w=h=0;
    free(v->cursor_pixels);
    v->cursor_pixels=copy; v->cursor=TRUE;
    v->cursor_w=w; v->cursor_h=h; v->cursor_x=x; v->cursor_y=y;
}

static BOOL pointer_new(rdpContext* c,rdpPointer* p)
{
    Pointer* own=(Pointer*)p;
    if (!p->width || !p->height || p->width>384 || p->height>384) return TRUE;
    own->pixels=calloc((size_t)p->width*p->height,4);
    if (!own->pixels) return FALSE;
    if (!freerdp_image_copy_from_pointer_data(own->pixels,PIXEL_FORMAT_BGRA32,p->width*4,0,0,
            p->width,p->height,p->xorMaskData,p->lengthXorMask,p->andMaskData,p->lengthAndMask,
            p->xorBpp,&c->gdi->palette)) {
        // Keep the session. This shape shows as the normal pointer.
        free(own->pixels); own->pixels=NULL;
    }
    return TRUE;
}

static void pointer_free(rdpContext* c,rdpPointer* p)
{
    (void)c;
    free(((Pointer*)p)->pixels);
    ((Pointer*)p)->pixels=NULL;
}

static BOOL pointer_set(rdpContext* c,rdpPointer* p)
{
    const BYTE* pixels=((Pointer*)p)->pixels;
    show_cursor((View*)c,pixels ? p->width:0,pixels ? p->height:0,pixels ? p->xPos:0,pixels ? p->yPos:0,pixels);
    return TRUE;
}
static BOOL pointer_hide(rdpContext* c) {show_cursor((View*)c,0,0,1,0,NULL); return TRUE;}
static BOOL pointer_normal(rdpContext* c) {show_cursor((View*)c,0,0,0,0,NULL); return TRUE;}
static BOOL pointer_move(rdpContext* c,UINT32 x,UINT32 y) {(void)c; (void)x; (void)y; return TRUE;}

static BOOL resize(rdpContext* c)
{
    UINT32 w=freerdp_settings_get_uint32(c->settings,FreeRDP_DesktopWidth);
    UINT32 h=freerdp_settings_get_uint32(c->settings,FreeRDP_DesktopHeight);
    if (!tf_dimensions(w,h) || !gdi_resize(c->gdi,w,h)) return FALSE;
    all_new((View*)c);
    return TRUE;
}

static BOOL before(freerdp* f)
{
    rdpContext* c=f->context;
    View* v=(View*)c;
    // Paint and resize on the thread that sends frames. GDI buffers are not locked.
    if (!freerdp_settings_set_bool(c->settings,FreeRDP_SynchronousDynamicChannels,TRUE)) return FALSE;
    v->dynamic=freerdp_settings_get_bool(c->settings,FreeRDP_DynamicResolutionUpdate);
    v->share=freerdp_settings_get_bool(c->settings,FreeRDP_RedirectClipboard);
    return PubSub_SubscribeChannelConnected(c->pubSub,connected)>=0 &&
           PubSub_SubscribeChannelDisconnected(c->pubSub,disconnected)>=0;
}

static BOOL after(freerdp* f)
{
    rdpContext* c=f->context;
    if (!tf_dimensions(freerdp_settings_get_uint32(c->settings,FreeRDP_DesktopWidth),
                       freerdp_settings_get_uint32(c->settings,FreeRDP_DesktopHeight))) return FALSE;
    if (!gdi_init(f,PIXEL_FORMAT_BGRX32)) return FALSE;
    c->update->BeginPaint=begin_paint;
    c->update->EndPaint=end_paint;
    c->update->DesktopResize=resize;
    rdpPointer pointer={0};
    pointer.size=sizeof(Pointer);
    pointer.New=pointer_new; pointer.Free=pointer_free; pointer.Set=pointer_set;
    pointer.SetNull=pointer_hide; pointer.SetDefault=pointer_normal; pointer.SetPosition=pointer_move;
    graphics_register_pointer(c->graphics,&pointer);
    all_new((View*)c);
    return TRUE;
}

static void finish(freerdp* f)
{
    PubSub_UnsubscribeChannelConnected(f->context->pubSub,connected);
    PubSub_UnsubscribeChannelDisconnected(f->context->pubSub,disconnected);
    if (f->context->gdi) gdi_free(f);
}

// Answer the window as soon as there is something new. A quiet desktop costs nothing.
static BOOL send_frame(View* v,int fd)
{
    if (!v->asked_frame) return TRUE;
    pthread_mutex_lock(&lock);
    BOOL news=v->parts.count || v->cursor || v->status || v->remote;
    pthread_mutex_unlock(&lock);
    if (!news) return TRUE;
    v->asked_frame=FALSE;
    rdpGdi* g=v->common.context.gdi;
    if (!g || !tf_dimensions(g->width,g->height) || !g->primary_buffer ||
        g->stride<(unsigned)g->width*4) return FALSE;
    pthread_mutex_lock(&lock);
    BYTE* text=v->remote;
    UINT32 n=v->remote_size;
    BYTE status=v->status;
    if (text && v->remote_kind==PICTURE_FORMAT) status|=TF_PICTURE;
    if (v->cursor) status|=TF_CURSOR;
    v->remote=NULL; v->remote_size=0; v->status=0;
    pthread_mutex_unlock(&lock);
    BOOL ok=tf_frame(fd,g->width,g->height,g->primary_buffer,g->stride,&v->parts,status,text,n);
    free(text);
    if (ok && v->cursor)
        ok=tf_cursor(fd,v->cursor_w,v->cursor_h,v->cursor_x,v->cursor_y,v->cursor_pixels);
    v->cursor=FALSE;
    v->parts.count=0;
    return ok;
}

// Input fails when the line to the server is gone. That is not the end of the
// window, so remember it and let the session loop reconnect.
static BOOL sent(View* v,BOOL ok)
{
    if (!ok) v->broken=TRUE;
    return TRUE;
}

static BOOL key(View* v,unsigned code,unsigned down)
{
    rdpInput* in=v->common.context.input;
    if (code==127) return !down || sent(v,freerdp_input_send_keyboard_pause_event(in));
    unsigned scan=tf_scan(code);
    if (!scan || (!down && !v->keys[code])) return TRUE;
    v->keys[code]=down;
    UINT16 flags=(scan&0x100 ? KBD_FLAGS_EXTENDED : 0) | (down ? KBD_FLAGS_DOWN : KBD_FLAGS_RELEASE);
    return sent(v,freerdp_input_send_keyboard_event(in,flags,(UINT8)scan));
}

static BOOL button(View* v,unsigned b,unsigned down)
{
    static const UINT16 masks[]={0,PTR_FLAGS_BUTTON1,PTR_FLAGS_BUTTON3,PTR_FLAGS_BUTTON2};
    UINT16 flags=0;
    if (b>=1 && b<=3) {
        v->buttons[b]=down;
        flags=masks[b] | (down ? PTR_FLAGS_DOWN : 0);
    } else if (down && b>=4 && b<=7) {
        flags=(b<6 ? PTR_FLAGS_WHEEL : PTR_FLAGS_HWHEEL) | ((b==5 || b==6) ? 0x188 : 120);
    } else if (b==8 || b==9) {
        // Back and forward
        if (!freerdp_settings_get_bool(v->common.context.settings,FreeRDP_HasExtendedMouseEvent)) return TRUE;
        flags=(b==8 ? PTR_XFLAGS_BUTTON1 : PTR_XFLAGS_BUTTON2) | (down ? PTR_XFLAGS_DOWN : 0);
        return sent(v,freerdp_input_send_extended_mouse_event(v->common.context.input,flags,v->x,v->y));
    } else return TRUE;
    return sent(v,freerdp_input_send_mouse_event(v->common.context.input,flags,v->x,v->y));
}

static void layout(View* v)
{
    pthread_mutex_lock(&lock);
    if (v->width && v->caps && v->disp) {
        DISPLAY_CONTROL_MONITOR_LAYOUT m={0};
        m.Flags=DISPLAY_CONTROL_MONITOR_PRIMARY;
        m.Width=v->width; m.Height=v->height;
        m.PhysicalWidth=m.Width*254/960; m.PhysicalHeight=m.Height*254/960;
        m.DesktopScaleFactor=100; m.DeviceScaleFactor=100;
        v->width=0;
        if (v->disp->SendMonitorLayout(v->disp,1,&m)!=0)
            fprintf(stderr,"Display resize refused. Scaling locally.\n");
    }
    pthread_mutex_unlock(&lock);
}

static BOOL command(View* v,FILE* stream)
{
    char line[80];
    unsigned a=0,b=0;
    if (!fgets(line,sizeof(line),stream) || !strchr(line,'\n')) return FALSE;
    int count=sscanf(line+1,"%u %u",&a,&b);
    switch (line[0]) {
        case 'F': v->asked_frame=TRUE; return TRUE;
        case 'M':
            if (count!=2 || a>=3840 || b>=2160) return FALSE;
            v->x=a; v->y=b;
            return sent(v,freerdp_input_send_mouse_event(v->common.context.input,PTR_FLAGS_MOVE,a,b));
        case 'B': return count==2 && button(v,a,b);
        case 'K': return count==2 && key(v,a,b);
        case 'R':
            for (unsigned i=0;i<256;i++) if (v->keys[i] && !key(v,i,0)) return FALSE;
            for (unsigned i=1;i<=3;i++) if (v->buttons[i] && !button(v,i,0)) return FALSE;
            return TRUE;
        case 'L': // Scroll, Num and Caps Lock, as in KBD_SYNC
            return count==1 && a<8 && sent(v,freerdp_input_send_synchronize_event(v->common.context.input,a));
        case 'D':
            if (count!=2 || !tf_dimensions(a,b)) return FALSE;
            v->width=a & ~1u; v->height=b;
            return TRUE;
        case 'C': case 'I': {
            BOOL picture=line[0]=='I';
            if (count!=1 || !v->share || (picture ? a<=40 || a>MAX_PICTURE : (a&1) || a<2 || a>MAX_TEXT)) return FALSE;
            BYTE* text=malloc(a);
            if (!text || fread(text,1,a,stream)!=a) {free(text);return FALSE;}
            pthread_mutex_lock(&lock);
            free(v->local); v->local=text; v->local_size=a;
            v->local_kind=picture ? PICTURE_FORMAT : TEXT_FORMAT;
            // 12: the server did not start its clipboard. clip_ready offers the text later.
            tell(v,!v->ready ? 12 : !advertise(v) ? 8 : 4);
            pthread_mutex_unlock(&lock);
            return TRUE;
        }
        case 'G':
            pthread_mutex_lock(&lock);
            if (!v->ready) tell(v,12);
            else if (!request(v)) tell(v,4);
            pthread_mutex_unlock(&lock);
            return TRUE;
        default: return FALSE;
    }
}

static void explain(rdpContext* c)
{
    UINT32 info=freerdp_error_info(c->instance);
    // Codes up to 12 are normal ends, such as a sign-out.
    if (info>12) {
        fprintf(stderr,"The server ended the session: %s\n",freerdp_get_error_info_string(info));
        return;
    }
    UINT32 code=freerdp_get_last_error(c);
    if (code) fprintf(stderr,"Reason: %s\n",freerdp_get_last_error_string(code));
}

// Stop trying when the tab is closed. FreeRDP would finish its own waiting time
// first. Nothing here needs saving, so leave at once.
static BOOL still_wanted(freerdp* f)
{
    struct pollfd sock={.fd=((View*)f->context)->fd,.events=POLLRDHUP};
    if (poll(&sock,1,0)>0 && (sock.revents&(POLLRDHUP|POLLHUP|POLLERR))) _exit(1);
    return TRUE;
}

// Only with +auto-reconnect, and only after a network failure.
static BOOL again(rdpContext* c)
{
    if (!freerdp_settings_get_bool(c->settings,FreeRDP_AutoReconnectionEnabled)) return FALSE;
    fprintf(stderr,"Connection lost. Trying to reconnect.\n");
    if (!client_auto_reconnect_ex(c->instance,still_wanted)) return FALSE;
    fprintf(stderr,"Connected again.\n");
    all_new((View*)c);
    ((View*)c)->broken=FALSE;
    return TRUE;
}

// The exit code after the connection ended. 0 is a normal end.
static int ended(rdpContext* c)
{
    explain(c);
    // The server ended it, for example after a sign-out or because
    // another computer took over. That is not a lost connection.
    UINT32 info=freerdp_error_info(c->instance);
    if (info==ERRINFO_SUCCESS && !freerdp_get_last_error(c)) fprintf(stderr,"The connection to the server was lost.\n");
    return info==ERRINFO_SUCCESS || info>12;
}

static int session(rdpContext* c,FILE* stream,HANDLE window)
{
    struct pollfd sock={.fd=fileno(stream),.events=POLLIN};
    for (;;) {
        if (freerdp_shall_disconnect_context(c)) {
            if (freerdp_error_info(c->instance)!=ERRINFO_SUCCESS || !again(c)) {explain(c); return 0;}
            continue;
        }
        HANDLE handles[64];
        DWORD n=freerdp_get_event_handles(c,handles,62);
        if (!n || n>62) return 1;
        handles[n++]=window;
        handles[n++]=((View*)c)->news;
        // Everything here wakes the loop. The time limit is only a safety net.
        DWORD result=WaitForMultipleObjects(n,handles,FALSE,1000);
        if (result==WAIT_FAILED) return 1;
        // Before the news is read, so nothing gets lost. WinPR never resets it.
        ResetEvent(((View*)c)->news);
        if (result!=WAIT_TIMEOUT && !freerdp_check_event_handles(c)) {
            if (again(c)) continue;
            return ended(c);
        }
        for (int i=0;i<128 && poll(&sock,1,0)>0;i++) {
            if (!(sock.revents&POLLIN) || !command((View*)c,stream)) return 0;
            if (((View*)c)->broken) break;
        }
        if (((View*)c)->broken) {
            // Closing the tab can be the reason as well. Then nobody waits.
            still_wanted(c->instance);
            // What the server said last, such as a sign-out, may still arrive.
            freerdp_check_event_handles(c);
            if (freerdp_error_info(c->instance)!=ERRINFO_SUCCESS || !again(c)) return ended(c);
        }
        layout((View*)c);
        if (!send_frame((View*)c,sock.fd)) return 0;
    }
}

int tf_rdp_worker(const char* path,int argc,char** argv)
{
    struct sockaddr_un addr={.sun_family=AF_UNIX};
    if (strlen(path)>=sizeof(addr.sun_path)) return 1;
    strcpy(addr.sun_path,path);
    int fd=socket(AF_UNIX,SOCK_STREAM|SOCK_CLOEXEC,0);
    if (fd<0 || connect(fd,(struct sockaddr*)&addr,sizeof(addr))<0) {
        perror("Desktop socket"); return 1;
    }
    FILE* stream=fdopen(fd,"r");
    if (!stream) {close(fd);return 1;}
    setvbuf(stream,NULL,_IONBF,0);
    RDP_CLIENT_ENTRY_POINTS ep={0};
    ep.Version=RDP_CLIENT_INTERFACE_VERSION;
    ep.Size=sizeof(RDP_CLIENT_ENTRY_POINTS_V1);
    ep.ContextSize=sizeof(View);
    HANDLE window=CreateFileDescriptorEvent(NULL,FALSE,FALSE,fd,WINPR_FD_READ);
    HANDLE news=CreateEvent(NULL,TRUE,FALSE,NULL);
    if (!window || !news) {fclose(stream);return 1;}
    rdpContext* c=freerdp_client_context_new(&ep);
    if (!c) {fclose(stream);return 1;}
    ((View*)c)->news=news;
    freerdp* f=c->instance;
    ((View*)c)->fd=fd;
    f->PreConnect=before;
    f->PostConnect=after;
    f->PostDisconnect=finish;
    f->AuthenticateEx=client_cli_authenticate_ex;
    f->VerifyCertificateEx=client_cli_verify_certificate_ex;
    f->VerifyChangedCertificateEx=client_cli_verify_changed_certificate_ex;
    int rc=1;
    if (freerdp_client_settings_parse_command_line(c->settings,argc,argv,FALSE)<0) {
        fprintf(stderr,"FreeRDP rejected the connection options. Review RDP settings.\n");
    } else if (freerdp_connect(f)) {
        rc=session(c,stream,window);
        if (!freerdp_disconnect(f)) rc=1;
    } else {
        fprintf(stderr,"RDP connection failed.\n");
        explain(c);
    }
    free(((View*)c)->local);
    free(((View*)c)->remote);
    free(((View*)c)->cursor_pixels);
    freerdp_client_context_free(c);
    CloseHandle(news);
    CloseHandle(window);
    fclose(stream);
    return rc;
}
