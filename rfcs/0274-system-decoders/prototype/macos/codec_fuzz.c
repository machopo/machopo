// Broken packets and broken headers for the codec's own interface. Without `ours` it
// is given room for as many channels as it is told of, and writes past it when the
// header says more; with it, room for 8 always. Also under libgmalloc.dylib:
//
//     clang -O1 -g -o codec_fuzz codec_fuzz.c -framework AudioToolbox
//     ./codec_fuzz <seconds> <seed> crates/media_ffmpeg/tests/samples [ours]
#include <AudioToolbox/AudioToolbox.h>
#include <AudioToolbox/AudioCodec.h>
#include <dlfcn.h>
#include <execinfo.h>
#include <signal.h>
#include <unistd.h>
static char W[256];static void bad(int s,siginfo_t*i,void*u){void*b[24];int n=backtrace(b,24);dprintf(1,"CRASH signal %d at %p while %s\n",s,i->si_addr,W);backtrace_symbols_fd(b,n>12?12:n,1);_exit(9);}
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <math.h>
static unsigned char*load(const char*p,long*n){FILE*f=fopen(p,"rb");if(!f){perror(p);exit(2);}fseek(f,0,SEEK_END);*n=ftell(f);rewind(f);unsigned char*b=calloc(1,*n+64);fread(b,1,*n,f);fclose(f);return b;}
static unsigned u32(unsigned char*p){return p[0]|p[1]<<8|p[2]<<16|(unsigned)p[3]<<24;}
static size_t esds(const unsigned char*asc,size_t n,unsigned char*o){unsigned char h[]={3,(unsigned char)(3+2+13+2+n+3),0,0,0,4,(unsigned char)(n+15),0x40,0x15,0,0,0,0,0,0,0,0,0,0,0,5,(unsigned char)n};memcpy(o,h,sizeof h);memcpy(o+sizeof h,asc,n);unsigned char t[]={6,1,2};memcpy(o+sizeof h+n,t,3);return sizeof h+n+3;}
static unsigned long long S;static unsigned rnd(void){S^=S<<13;S^=S>>7;S^=S<<17;return(unsigned)(S>>11);}
static int OURS;
int main(int c,char**v){double lim=atof(v[1]);struct sigaction sa={.sa_sigaction=bad,.sa_flags=SA_SIGINFO};sigaction(SIGSEGV,&sa,0);sigaction(SIGBUS,&sa,0);sigaction(SIGABRT,&sa,0);S=atoi(v[2])*7919ull+1;OURS=c>4;void*h=dlopen("/System/Library/Components/AudioCodecs.component/Contents/MacOS/AudioCodecs",RTLD_NOW);
 struct{const char*w,*f;UInt32 s;}K[]={{"aac","ACMP4AACLowComplexityDecoderFactory",'aac '},{"he_aac","ACMP4AACHighEfficiencyDecoderFactory",'aach'},{"he_aac_v2","ACMP4AACHighEfficiencyV2DecoderFactory",'aacp'}};
 time_t t0=time(0);long runs=0,pk=0,errs=0,inits=0,over=0,nan=0,most=0;double slow=0;
 while(time(0)-t0<lim){int i=rnd()%3,cl=rnd()%3;char p[512];long n;snprintf(p,512,"%s/%s.packets",v[3],K[cl].w);unsigned char*f=load(p,&n);unsigned an=u32(f+12),cnt=u32(f+16);
  unsigned char asc[64];memcpy(asc,f+20,an);if(rnd()%2)for(int k=0;k<1+rnd()%4;k++)asc[rnd()%an]^=1<<(rnd()%8);unsigned char ck[128];size_t cn=esds(asc,an,ck);if(rnd()%8==0)ck[rnd()%cn]^=1<<(rnd()%8);if(rnd()%16==0)cn=rnd()%cn;
  AudioComponentDescription d={'adec',K[i].s,'appl',0,0};AudioComponentPlugInInterface*q=((AudioComponentFactoryFunction)dlsym(h,K[i].f))(&d);if(q->Open(q,(AudioComponentInstance)q)){continue;}
  UInt32 ch=rnd()%4?2:1+rnd()%8;AudioStreamBasicDescription in={rnd()%4?48000:8000*(1+rnd()%12),K[i].s,0,0,i?2048:1024,0,ch,0,0},o={in.mSampleRate,kAudioFormatLinearPCM,9,4*ch,1,4*ch,ch,32,0};
  AudioCodecInitializeProc init=(void*)q->Lookup(kAudioCodecInitializeSelect);AudioCodecAppendInputDataProc app=(void*)q->Lookup(kAudioCodecAppendInputDataSelect);AudioCodecProduceOutputPacketsProc prod=(void*)q->Lookup(kAudioCodecProduceOutputDataSelect);AudioCodecResetProc rst=(void*)q->Lookup(kAudioCodecResetSelect);
  runs++;snprintf(W,256,"initialize, codec %s, clip %s, ch %u, cookie %zu",K[i].w,K[cl].w,ch,cn);if(init(q,&in,&o,ck,(UInt32)cn)){q->Close(q);free(f);continue;}inits++;
  UInt32 room=OURS?2048*4*8:2048*4*ch;unsigned char*out=malloc(room+64);unsigned char*x=f+20+an;
  for(unsigned k=0;k<cnt;k++){UInt32 len=u32(x);x+=4;unsigned char*pkt=malloc(len?len:1);memcpy(pkt,x,len);x+=len;snprintf(W,256,"codec %s clip %s ch %u, cookie %zu, packet %u of %u",K[i].w,K[cl].w,ch,cn,k,len);UInt32 l=len;int m=rnd()%6;if(m<3)for(int z=0;z<1+rnd()%8;z++)pkt[rnd()%len]^=1<<(rnd()%8);else if(m==3)l=rnd()%(len+1);else if(m==4)for(UInt32 z=rnd()%len;z<len;z++)pkt[z]=rnd();
   UInt32 sz=l,np=1;AudioStreamPacketDescription pd={0,0,l};struct timespec a,b;clock_gettime(CLOCK_MONOTONIC,&a);OSStatus e=app(q,pkt,&sz,&np,&pd);free(pkt);
   for(int z=0;z<4;z++){memset(out+room,0x5a,64);UInt32 os=room,op=2048,st=0;OSStatus e2=prod(q,out,&os,&op,NULL,&st);for(int y=0;y<64;y++)if(out[room+y]!=0x5a){over++;if(over<12){int last=63;while(out[room+last]==0x5a)last--;printf("past: codec %s clip %s ch %u rate %.0f, asc",K[i].w,K[cl].w,ch,in.mSampleRate);for(unsigned a2=0;a2<an;a2++)printf(" %02x",asc[a2]);printf(" cn %zu, gave %u frames %u bytes of %u, status %u, err %d, wrote to +%d\n",cn,op,os,room,st,(int)e2,last+1);}break;}if(os>room||op>2048){over++;if(over<12)printf("says more: %u bytes of %u, %u frames err %d\n",os,room,op,(int)e2);}if(op>most)most=op;if(!e2)for(UInt32 y=0;y<op*ch;y++)if(!isfinite(((float*)out)[y])){nan++;break;}if(e2)errs++;if(e2||st!=kAudioCodecProduceOutputPacketSuccessHasMore)break;}
   clock_gettime(CLOCK_MONOTONIC,&b);double el=(b.tv_sec-a.tv_sec)*1e3+(b.tv_nsec-a.tv_nsec)/1e6;if(el>slow)slow=el;if(e)errs++;pk++;if(rnd()%20==0)rst(q);}
  free(out);q->Close(q);free(f);}
 printf("seed %s: %ld decoders, %ld opened, %ld packets, %ld errors, wrote past its room %ld, not a number %ld, most frames %ld, slowest %.1f ms\n",v[2],runs,inits,pk,errs,over,nan,most,slow);}
