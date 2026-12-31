"""Offline checks for the native worker, keyboard and per-process password pipe."""
from pathlib import Path
import runpy, subprocess, tempfile, shutil
from unittest.mock import patch
root=Path(__file__).resolve().parents[1]
src=root/'src'
api=runpy.run_path(str(src/'tunnel.py'))
start=api['start_desktop']
with tempfile.TemporaryDirectory() as work:
    stub=Path(work)/'worker'
    stub.write_text("""#!/usr/bin/python3 -I
import os,sys
assert sys.argv[1:3]==['--native-rdp','/test/view']
if sys.argv[3].startswith('/args-from:fd:'):
    assert len(sys.argv)==4
    with os.fdopen(int(sys.argv[3].split(':')[-1]),'rb') as pipe:
        assert pipe.read().splitlines()==[b'/v:desk',b'/u:test',b'/p:synthetic test']
else:
    assert sys.argv[3:]==['/v:desk','/u:test']
""")
    stub.chmod(0o700)
    start.__globals__['NATIVE_VIEW']='/test/view'
    flags=['/v:desk','/u:test']
    assert start(str(stub),flags).wait(timeout=5)==0
    with patch('subprocess.run',return_value=subprocess.CompletedProcess([],0,b'synthetic test')):
        assert start(str(stub),flags,('ref',)).wait(timeout=5)==0
    start.__globals__['NATIVE_VIEW']=None
    with patch.object(subprocess,'Popen') as spawn:
        start('xfreerdp',flags)
        assert spawn.call_args.args[0]==['xfreerdp',*flags]
    test=Path(work)/'keys'
    subprocess.run(['cc','-Wall','-Werror','-I',str(src),'-x','c','-','-o',test],check=True,text=True,input=r'''
#include "rdp_wire.h"
#include <unistd.h>
#include <string.h>
#include <assert.h>
int main(void) {
    assert(tf_scan(38)==0x1e && tf_scan(37)==0x1d && tf_scan(64)==0x38);
    assert(tf_scan(119)==0x153 && tf_scan(108)==0x138 && tf_scan(105)==0x11d);
    assert(tf_scan(104)==0x11c && tf_scan(111)==0x148 && tf_scan(133)==0x15b);
    assert(!tf_scan(0) && !tf_scan(256) && !tf_scan(65535));
    assert(tf_dimensions(200,200) && tf_dimensions(3840,2160));
    assert(!tf_dimensions(199,200) && !tf_dimensions(3840,2161));
    static unsigned char pixels[200][804];
    for (unsigned y=0;y<200;y++) for (unsigned i=0;i<804;i++) pixels[y][i]=i<800 ? y*7+i*13:255;
    const unsigned char text[]={65,0,0,0};
    const TfParts all={.part={{0,0,200,200}},.count=1},two={.part={{10,20,3,2},{197,199,3,1}},.count=2},outside={.part={{198,0,3,1}},.count=1};
    assert(!tf_frame(1,200,200,pixels[0],799,&all,0,NULL,0));
    assert(!tf_frame(1,200,200,pixels[0],804,&outside,0,NULL,0));
    assert(!tf_frame(1,200,200,NULL,0,NULL,0,text,3));
    assert(!tf_frame(1,200,200,NULL,0,NULL,TF_PICTURE,text,0));
    assert(!tf_frame(1,200,200,NULL,0,NULL,TF_PICTURE,text,MAX_PICTURE+1));
    assert(!tf_cursor(1,385,1,0,0,text) && !tf_cursor(1,1,0,0,0,text) && !tf_cursor(1,1,1,0,0,NULL));
    assert(tf_frame(1,200,200,pixels[0],804,&all,2,text,4));
    assert(tf_frame(1,3840,2160,NULL,0,NULL,0,NULL,0));
    assert(tf_frame(1,200,200,pixels[0],804,&two,4,NULL,0));
    assert(tf_frame(1,200,200,NULL,0,NULL,TF_PICTURE|TF_CURSOR,text,3));
    assert(tf_cursor(1,1,1,0,0,text));
    // Changed parts: near ones become one, empty ones do not count, and many still fit.
    TfParts p={.count=0};
    tf_add(&p,(TfPart){0,0,10,10});
    tf_add(&p,(TfPart){20,0,5,5});
    assert(p.count==1 && p.part[0].w==25 && p.part[0].h==10);
    tf_add(&p,(TfPart){300,300,1,1});
    tf_add(&p,(TfPart){600,600,0,9});
    assert(p.count==2);
    for (int i=0;i<60;i++) {
        TfPart n={(i*37%60)*60,(i*53%36)*60,5,5};
        tf_add(&p,n);
        int inside=0;
        for (unsigned k=0;k<p.count;k++) {
            TfPart o=p.part[k];
            inside|=n.x>=o.x && n.y>=o.y && n.x+n.w<=o.x+o.w && n.y+n.h<=o.y+o.h;
        }
        assert(inside && p.count<=TF_PARTS);
    }
    return 0;
}
''')
    import socket,struct
    parent,child=socket.socketpair()
    with parent,child:
        proc=subprocess.Popen([test],stdout=child)
        child.close()
        with parent.makefile('rb') as data:
            def part(x,y,w,h):
                assert struct.unpack('>HHHH',data.read(8))==(x,y,w,h)
                want=b''.join(bytes((row*7+i*13)&255 for i in range(x*4,(x+w)*4)) for row in range(y,y+h))
                assert data.read(w*h*4)==want
            assert struct.unpack('>BHHIH',data.read(11))==(3,200,200,4,1)
            part(0,0,200,200)
            assert data.read(4)==bytes([65,0,0,0])
            assert struct.unpack('>BHHI',data.read(9))==(0,3840,2160,0)
            assert struct.unpack('>BHHIH',data.read(11))==(5,200,200,0,2)
            part(10,20,3,2)
            part(197,199,3,1)
            assert struct.unpack('>BHHI',data.read(9))==(50,200,200,3)
            assert data.read(3+8+4)==bytes([65,0,0, 0,1,0,1,0,0,0,0, 65,0,0,0])
        assert proc.wait(timeout=5)==0
    # WinPR never resets an event by itself. The session loop would not rest any more.
    helper=(src/'native_rdp.c').read_text()
    assert 'CreateEvent(NULL,TRUE,' in helper and 'CreateEvent(NULL,FALSE,' not in helper and 'ResetEvent(' in helper
    libs=['freerdp-client3','freerdp3','winpr3']
    if shutil.which('pkg-config') and subprocess.call(['pkg-config','--exists',*libs])==0:
        flags=subprocess.check_output(['pkg-config','--cflags',*libs],text=True).replace('-I','-isystem ').split()
        subprocess.run(['cc','-std=gnu11','-Werror=incompatible-pointer-types','-fsyntax-only',*flags,src/'native_rdp.c'],check=True)
    else:
        print('FreeRDP header check skipped (development packages unavailable).')
print('Native launch, protected password pipe, external launch, Linux scancodes, changed parts of the picture, clipboard framing and size limits passed.')
