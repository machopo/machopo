// Decodes AAC with the system's codec by its own interface (AudioCodec.h), without
// AudioConverter, which asks AudioComponentRegistrar for its codecs. The bundle is
// loaded before the sandbox; in it nothing is looked up:
//
//     clang -O1 -o codec codec.c -framework AudioToolbox -framework CoreFoundation -lsandbox
//     ./codec <profile.sb|none> crates/media_ffmpeg/tests/samples
#include <AudioToolbox/AudioToolbox.h>
#include <AudioToolbox/AudioCodec.h>
#include <dlfcn.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <mach/mach_time.h>
extern OSStatus AudioComponentFetchServerRegistrations(CFDataRef*);
int sandbox_init_with_parameters(const char*,uint64_t,const char*const[],char**);
static double ms(void){mach_timebase_info_data_t b;mach_timebase_info(&b);return mach_absolute_time()*(double)b.numer/b.denom/1e6;}
static char*load(const char*p,long*n){FILE*f=fopen(p,"rb");if(!f){perror(p);exit(2);}fseek(f,0,SEEK_END);*n=ftell(f);rewind(f);char*b=calloc(1,*n+64);fread(b,1,*n,f);fclose(f);return b;}
static unsigned u32(unsigned char*p){return p[0]|p[1]<<8|p[2]<<16|(unsigned)p[3]<<24;}
static size_t esds(const unsigned char*asc,size_t n,unsigned char*o){unsigned char h[]={3,(unsigned char)(3+2+13+2+n+3),0,0,0,4,(unsigned char)(n+15),0x40,0x15,0,0,0,0,0,0,0,0,0,0,0,5,(unsigned char)n};memcpy(o,h,sizeof h);memcpy(o+sizeof h,asc,n);unsigned char t[]={6,1,2};memcpy(o+sizeof h+n,t,3);return sizeof h+n+3;}
static const char*cc(OSStatus e){static char s[24];UInt32 q=CFSwapInt32HostToBig(e);snprintf(s,24,"%d '%.4s'",(int)e,(char*)&q);return e?s:"ok";}
int main(int c,char**v){setvbuf(stdout,0,_IONBF,0);long n;char*prof=strcmp(v[1],"none")?load(v[1],&n):NULL;double t=ms();
 void*h=dlopen("/System/Library/Components/AudioCodecs.component/Contents/MacOS/AudioCodecs",RTLD_NOW|RTLD_LOCAL);
 struct{const char*w,*f;UInt32 s;AudioComponentFactoryFunction p;char*clip,*ref;long cn,rn;}K[]={{"aac","ACMP4AACLowComplexityDecoderFactory",'aac '},{"he_aac","ACMP4AACHighEfficiencyDecoderFactory",'aach'},{"he_aac_v2","ACMP4AACHighEfficiencyV2DecoderFactory",'aacp'}};
 for(int i=0;i<3;i++){K[i].p=(AudioComponentFactoryFunction)dlsym(h,K[i].f);char p[512];snprintf(p,512,"%s/%s.packets",v[2],K[i].w);K[i].clip=load(p,&K[i].cn);snprintf(p,512,"%s/%s.s16",v[2],K[i].w);K[i].ref=load(p,&K[i].rn);}
 printf("loading: %.2f ms\n",ms()-t);
 if(prof){const char*pa[]={"BROWSER_PID","1",NULL};char*er=NULL;if(sandbox_init_with_parameters(prof,0,pa,&er)){printf("%s\n",er);return 2;}}
 fprintf(stderr,"-- sandboxed\n");
 for(int i=0;i<3;i++){t=ms();AudioComponentDescription d={'adec',K[i].s,'appl',0,0};AudioComponentPlugInInterface*p=K[i].p(&d);if(!p){printf("no plug-in\n");continue;}
  OSStatus e=p->Open(p,(AudioComponentInstance)p);printf("%s open %s",K[i].w,cc(e));
  AudioCodecInitializeProc init=(AudioCodecInitializeProc)p->Lookup(kAudioCodecInitializeSelect);AudioCodecAppendInputDataProc app=(AudioCodecAppendInputDataProc)p->Lookup(kAudioCodecAppendInputDataSelect);AudioCodecProduceOutputPacketsProc prod=(AudioCodecProduceOutputPacketsProc)p->Lookup(kAudioCodecProduceOutputDataSelect);
  unsigned char*f=(unsigned char*)K[i].clip;unsigned an=u32(f+12),cnt=u32(f+16);unsigned char*q=f+20+an,ck[128];size_t cn=esds(f+20,an,ck);
  AudioStreamBasicDescription in={48000,K[i].s,0,0,i?2048:1024,0,2,0,0},o={48000,kAudioFormatLinearPCM,9,8,1,8,2,32,0};
  e=init(p,&in,&o,ck,(UInt32)cn);printf(", initialize %s, %.2f ms\n  frames:",cc(e),ms()-t);if(e)continue;
  float*out=calloc(8,8192*(cnt+4));size_t got=0;
  for(unsigned k=0;k<cnt;k++){UInt32 len=u32(q);q+=4;UInt32 sz=len,np=1;AudioStreamPacketDescription pd={0,0,len};e=app(p,q,&sz,&np,&pd);q+=len;UInt32 os=8192*8,op=4096,st=0;OSStatus e2=prod(p,out+got*2,&os,&op,NULL,&st);if(k<3||e||e2)printf(" %u(took %u, %s, status %u)",op,np,cc(e?e:e2),st);if(!e2)got+=op;}
  short*r=(short*)K[i].ref;size_t rf=K[i].rn/4;long off=(long)got-(long)rf;double mx=0;for(size_t x=0;x<rf;x++){long j=(long)x+off;if(j<0)continue;for(int g=0;g<2;g++)mx=fmax(mx,fabs(out[j*2+g]-r[x*2+g]/32768.0));}
  printf(" total %zu of %zu, most off %.6f\n",got,rf,mx);e=p->Close(p);printf("  close %s\n",cc(e));}
 AudioFileStreamID s;OSStatus e=AudioFileStreamOpen(NULL,(void*)main,(void*)main,kAudioFileAAC_ADTSType,&s);printf("AudioFileStreamOpen %d\n",(int)e);}
