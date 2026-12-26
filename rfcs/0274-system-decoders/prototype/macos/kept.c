// What a converter that is made before the sandbox leaves open: from in the sandbox
// the registrar still answers.
//
//     clang -O1 -o kept kept.c -framework AudioToolbox -framework CoreFoundation -lsandbox
//     ./kept <profile.sb> <warm|cold>
#include <AudioToolbox/AudioToolbox.h>
#include <CoreFoundation/CoreFoundation.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
extern OSStatus AudioComponentFetchServerRegistrations(CFDataRef*);
int sandbox_init_with_parameters(const char*,uint64_t,const char*const[],char**);
static char*load(const char*p){FILE*f=fopen(p,"rb");fseek(f,0,SEEK_END);long n=ftell(f);rewind(f);char*b=calloc(1,n+1);fread(b,1,n,f);fclose(f);return b;}
static void pref(const char*w){CFPropertyListRef v=CFPreferencesCopyAppValue(CFSTR("AppleLocale"),CFSTR("com.apple.finder"));CFArrayRef k=CFPreferencesCopyKeyList(CFSTR("com.apple.finder"),kCFPreferencesCurrentUser,kCFPreferencesAnyHost);printf("%s: finder's preferences: %ld keys\n",w,k?CFArrayGetCount(k):-1L);if(v)CFRelease(v);}
int main(int c,char**v){int warm=!strcmp(v[2],"warm");char*p=load(v[1]);
 if(warm){AudioStreamBasicDescription in={48000,kAudioFormatMPEG4AAC,0,0,1024,0,2,0,0},o={48000,kAudioFormatLinearPCM,9,8,1,8,2,32,0};AudioConverterRef a;OSStatus e=AudioConverterNew(&in,&o,&a);printf("warm %d\n",(int)e);AudioConverterDispose(a);}
 const char*pa[]={"BROWSER_PID","1",NULL};char*er=NULL;if(sandbox_init_with_parameters(p,0,pa,&er)){printf("%s\n",er);return 2;}
 pref("inside");CFDataRef d=NULL;OSStatus e=AudioComponentFetchServerRegistrations(&d);printf("inside: the registrar answers %d, %ld bytes\n",(int)e,d?CFDataGetLength(d):0);}
