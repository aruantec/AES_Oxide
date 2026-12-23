layout(binding=1) uniform sampler linearSampler;
layout(binding=2) uniform texture2D frame;
layout(binding=3) uniform texture2D author;
layout(binding=4) uniform texture2D group;
layout(binding=5) uniform texture2D back;
layout(binding=6) uniform texture2D blurred;
layout(binding=7) uniform texture2D brand;
layout(binding=8) uniform texture2D features;
layout(binding=9) uniform texture2D gametext;
layout(binding=10) uniform texture2D capture;
layout(binding=11) uniform texture2D fragments;
layout(binding=12) uniform texture2D stitle;
layout(binding=13) uniform texture2D starsglow;
layout(binding=14) uniform texture2D avatar;
#define t flight.timeline.x
#define b flight.timeline.z
layout(location=0) in vec2 uv;
layout(location=0) out vec4 frag;
#define S smoothstep
float ease(float x){x=clamp(x,0.,1.);return x*x*x*(x*(x*6.-15.)+10.);}
vec4 card(texture2D img, vec2 origin, vec2 sz){
 vec2 v=(uv-origin)/sz;
 vec4 q=texture(sampler2D(img,linearSampler),v);
 return all(equal(v,clamp(v,0.,1.)))?q:vec4(0);
}
vec3 sparkle(vec2 p){
 p=abs(p);float g=exp(-length(p)*128.)*1.6;
 g+=exp(-p.y*1150.-p.x*24.)+exp(-p.x*1150.-p.y*30.);
 return g*vec3(.67,.87,1.14);
}

float sat(float v){return clamp(v,0.,1.);}
vec3 glint(vec2 p){
 p=abs(p);float g=exp(-length(p)*170.)*1.6;
 g+=exp(-p.y*1200.-p.x*24.)+exp(-p.x*1200.-p.y*52.);
 return g*vec3(.74,1.,1.15);
}
vec3 chrome(float y){
 vec3 sky=mix(vec3(.015,.021,.09),vec3(.34,.55,.88),S(-.32,.32,y));
 sky=mix(sky,vec3(1.2,1.13,.97),S(.23,.48,y));
 sky=mix(sky,vec3(.02,.015,.095),S(.48,.492,y));
 sky=mix(sky,vec3(.31,.1,.51),S(.49,.69,y));
 sky=mix(sky,vec3(.95,.86,1.19),S(.65,.82,y));
 sky=mix(sky,vec3(.16,.22,.46),S(.82,1.13,y));
 return sky+vec3(.25,.42,.71)*pow(.5+.5*cos(y*18.),6.);
}
vec3 title(vec2 p,vec3 col){
 float d=t-3.68;
 float entry=t>45.?1.:1.;
 float scale=t>45.?1.:(.09+.91*entry)*(1.+.016*cos(d*1.05)+.009*b+.08*S(4.,7.6,d));
 vec2 q=p-vec2(0.,-.07+.014*sin(d*1.59));
 q.x+=(q.y*.025*sin(t*1.52));
 q/=scale;
 q.y*=1.+.014*cos(q.x*4.+t);
 vec2 st=q/vec2(1.069,.346)+.5;
 float sdf=texture(sampler2D(brand,linearSampler),st).r-.5;
 float aa=max(fwidth(sdf),.005);
 float alpha=S(-aa*.59,aa*.59,sdf);
 float shine=t>45.?-1.+2.71*ease((t-49.21)/1.69):fract((t-1.4)*.37)*2.-.5;
 if(alpha>0.){
    vec2 e=vec2(1./1320.,0.);
    vec2 g=vec2(texture(sampler2D(brand,linearSampler),st+e).x-texture(sampler2D(brand,linearSampler),st-e).x,texture(sampler2D(brand,linearSampler),st+vec2(0.,1./428.)).x-texture(sampler2D(brand,linearSampler),st-vec2(0.,1./428.)).x);
    g/=length(g)+.0001;
    float bev=1.-S(.081,.144,sdf);
    float k=st.y*1.12-.02+.05*sin(6.7*st.x+t*.7)+.043*sin(11.*st.x+t*.59)+g.y*bev*.55;
    vec3 surface=chrome(k)*(.8+.24*cos(7.*st.x-d*.7));
    float sweep=st.x+.18*st.y-shine;
    surface+=vec3(1,.94,.87)*(.51*exp(-sweep*sweep*96.)+.54*exp(-sweep*sweep*2700.));
    surface+=vec3(1.,.94,.83)*(pow(max(0.,dot(g,vec2(.62,.785))),4.)*.88*bev+.86*exp(-abs(sdf-.127)*92.)+.88*exp(-abs(sdf-.011)*110.));
    surface*=1.-.62*exp(-abs(sdf-.169)*135.);
    surface+=vec3(.07,.1,.2)*exp(-abs(sdf-.23)*27.);
    col=mix(col,surface,alpha);
 }
 float reveal=t>45.?ease((t-48.58)/1.15):1.;
 vec2 ink=(q-vec2(.075,.206))/vec2(.933,.302)+.5;
 vec4 c=texture(sampler2D(brand,linearSampler),vec2(ink.x,ink.y*.78+.11));
 float v=S(.0,.11,reveal*1.14-ink.x);
 if(ink.y>=0.&&ink.y<=1.&&ink.x>=0.&&ink.x<=1.){
    col=mix(col,vec3(0,.028,.096),v*.8*min(1.,c.z*2.9));
    col+=v*vec3(.01,.32,1.)*(c.z*.76+c.a*.97);
    col=mix(col,mix(vec3(.66,1.05,1.32),vec3(.01,.52,1.32),ink.y),c.g*v);
 }
 col+=glint((st-vec2(.86,.119))*vec2(.93,.39))*(.5+.5*cos(3.35*d))*.94;
 col+=glint((st-vec2(.09,.87))*vec2(.93,.39))*(.5-.5*cos(3.35*d))*.85;
 return col;
}

float rectdist(vec2 q,vec2 size,float r){
  vec2 d=abs(q)-size+r;
  return min(0.,max(d.x,d.y))+length(max(d,0.))-r;
}
vec4 atlas(texture2D img,vec2 st,float idx,float total){
   vec4 v=texture(sampler2D(img,linearSampler),vec2(st.x,(st.y+idx)/total));
   return all(equal(st,clamp(st,0.,1.)))?v:vec4(0.);
}
vec3 captions(vec3 c,vec2 p){
  if(t>4.65 && t<17.45){
    float row=t<9.44?0.:t<12.03?1.:t<15.13?2.:3.;
    float u=row==0.?(t-4.65)*3.2/4.79:row==1.?(t-9.44)*3.2/2.59:row==2.?(t-12.03)*3.2/3.1:(t-15.13)*3.2/2.32;
    float a=ease(u/.51)*(1.-ease((u-2.67)/.53));
    vec2 v=p-vec2(0.,.236+.046*(1.-ease(u/.63))-.02*ease((u-2.64)/.56));
    vec2 st=v/vec2(1.047,.228)+.5;
    vec4 txt=atlas(features,st,row,4.);
    float soft=exp(-pow(abs(v.y)*4.69,2.1)-pow(abs(v.x)*1.46,4.));
    c*=1.-.94*soft*a;
    float bars=.208+(.057*ease(u/.77));
    float inner=row==0.?.116:(row==1.?.082:(row==2.?.071:.138));
    c+=vec3(.98,.67,.26)*a*exp(-abs(v.y+.066)*1290.)*S(inner,inner+.032,abs(v.x))*(1.-S(bars-.052,bars,abs(v.x)));
    c=mix(c,txt.rgb,txt.a*a);
  }
  return c;
}
vec3 theater(vec3 c,vec2 p){
 if(t<30.95 || t>=58.95)return c;
 float idx=floor((t-30.95)/4.);
 float sec=mod(t-30.95,4.)*1.3125;
 float dir=mod(idx,2.)==1.?1.:-1.;
 float entry=ease(sec/.81), depart=ease((sec-4.56)/.69);
 float fade=S(.0,.44,sec)*(1.-S(4.81,5.25,sec));
 vec3 tint=idx==6.?vec3(.11,.88,1.31):idx==4.?vec3(1.3,.57,.13):idx==2.?vec3(.02,.84,1.18):idx==3.?vec3(.98,.33,.15):idx==0.?vec3(.04,.94,1.31):(idx==1.?vec3(.72,.32,1.35):vec3(1.35,.17,.48));
 float aspect=idx==0.?1280./642.:(idx==1.?1088./780.:idx==2.?1128./842.:idx==4.?1128./788.:idx==5.?1128./700.:1128./682.);
 float width=(idx==0.?.787:.678)*(.16+.78*entry+.11*sec/5.25+.64*depart);
 float angle=dir*(.25+.36*(1.-entry)-.09*sin(sec*.85)+.32*depart);
 float roll=.028*sin(sec*1.08+idx);
 vec2 center=vec2(dir*(.028+.205*entry+.93*depart),-.025+.016*cos(sec+idx)+.041*(1.-entry));
 vec2 v=p-center;
 v=mat2(cos(roll),-sin(roll),sin(roll),cos(roll))*v;
 // Intersect the view rays with a tilted display plane.
 float depth=max(.21,1.+v.x*tan(angle)/.79);
 vec2 q=vec2(v.x/cos(angle),v.y)/(depth*width);
 float h=.5/aspect;
 vec2 panel=q-vec2(0.,.0475);
 float border=rectdist(panel,vec2(.526,h+.074),.036);
 float display=rectdist(q,vec2(.5,h),.014);
 float aa=max(fwidth(border),.0008);
 vec3 casing=vec3(.008,.015,.048)+tint*.023;
 casing+=tint*(.62*exp(-abs(border+.008)*335.)+.07*exp(-abs(border)*42.));
 casing+=tint*.56*exp(-abs(display-.003)*451.);
 float lo=abs(q.x+.424);
 float led=S(.37,.43,abs(q.x));
 casing+=tint*led*.87*exp(-abs(border+.012)*261.);
 float light=sin(q.x*4.+q.y*2.-sec*2.7);
 casing+=tint*pow(.5+.5*light,18.)*exp(-abs(border+.004)*120.);
 vec4 txt=atlas(gametext,vec2(q.x+.5,(q.y-h-.012)/.096),idx,7.);
 casing=mix(casing, q.x<-.16?tint:txt.rgb,txt.a);
 vec2 st=vec2(q.x+.5,q.y*aspect+.5);
 vec3 film=texture(sampler2D(capture,linearSampler),st).rgb;
 film+=vec3(.01,.02,.034)*pow(max(0.,1.-abs(st.x+st.y*.22-1.42+.42*sec)),14.);
 film*=.99+.01*cos(st.y*1765.);
 vec3 screen=mix(casing,film,1.-S(-aa,aa,display));
 c*=1.-.62*fade*exp(-max(0.,border)*8.);
 c+=tint*fade*(.089*exp(-abs(border)*21.)+.19*exp(-abs(border)*129.));
 c=mix(c,screen,fade*(1.-S(-aa,aa,border)));
 c+=tint*fade*.41*sparkle((q-vec2(-.49+.978*ease((sec-.27)/1.34),-h-.02))*.94)*S(.3,.67,sec)*(1.-S(1.22,1.66,sec));
 return c;
}
float noise21(vec2 a){vec3 v=fract(a.xyx*vec3(.1031,.11369,.13787));v+=dot(v,v.yzx+19.19);return fract((v.x+v.z)*v.y);}
float gas(vec2 p){
 vec2 a=floor(p),u=fract(p);u=u*u*(3.-2.*u);
 return mix(mix(noise21(a),noise21(a+vec2(1,0)),u.x),mix(noise21(a+vec2(0,1)),noise21(a+1.),u.x),u.y);
}
vec3 skyward(vec2 p,float u){
 float flight=ease((u-.35)/3.7);
 float fl=sin(3.14159*flight);
 vec2 orig=p;
 p.y+=.105;
 float r=length(p);
 vec2 cloud=vec2(p.x+.075*u,p.y+.227*p.x-.21*flight);
 float n=0.,amp=.55;
 for(int i=0;i<5;i++){
    n+=gas(cloud*3.)*amp;cloud=mat2(1.7,-1.23,1.23,1.7)*cloud+.42; amp*=.54;
 }
 vec3 ink=mix(vec3(.018,.19,.56),vec3(.41,.036,.52),smoothstep(-.55,.47,p.x+.32*n));
 vec3 c=vec3(.0026,.004,.021)+vec3(.021,.069,.209)*exp(-r*4.4);
 c+=ink*pow(max(0.,n),2.3)*exp(-abs(p.y+.21*p.x-.21+.18*(n-.5))*6.)*(1.26-.47*flight);
 for(int i=0;i<4;i++){
    float a=float(i);
    vec2 g=(p/(1.+(.05+.065*a)*flight)-vec2(.013*u,.07*flight+.013*u)*a)*(14.+a*19.);
    vec2 k=floor(g);
    float h=noise21(k+13.*a);
    vec2 v=fract(g)-vec2(.19)-.62*vec2(noise21(k+57.),noise21(k-3.));
    float size=length(v);
    float power=.4+.6*pow(.5+.5*cos(u*(1.2+a*.45)+h*425.),3.);
    vec3 glitter=mix(vec3(.33,.64,1.16),vec3(1.,.82,.64),noise21(k+.13));
    c+=glitter*power*pow(h,8.)*(exp(-size*size*(1630.-a*325.))+.18*exp(-size*12.));
    if(i<2&&h>.978)c+=sparkle(v*.065)*power*.64;
 }
 // Successive curtains of light rising into the star field
 for(int i=0;i<22;i++){
    float j=float(i);
    float k=noise21(vec2(j,82.));
    float l=noise21(vec2(j,15.));
    float t0=u-.4-.94*k;
    float h=ease(t0/(1.91+l));
    float a=1.28*sin(h*3.141592);
    vec2 head=vec2((j/21.-.5)*1.8*(1.-.52*h)+.06*sin(h*5.+j),.84-1.6*h);
    vec2 q=p-head;
    q.x+=q.y*(.22-.48*j/21.);
    vec3 tone=mix(vec3(.09,.74,1.35),vec3(.59,.19,1.42),k);
    float glow=exp(-abs(q.x)*54.)*.24+exp(-abs(q.x)*1220.)*.6;
    c+=a*tone*glow*exp(-abs(q.y)*3.2)*S(-.014,.012,q.y);
    c+=a*glint(q)*.8;
 }
 for(int j=0;j<3;j++){
    float a=float(j);float q=u-2.9-a*1.74;
    vec2 d=p-vec2(.89-q*1.06,-.31+.087*a+.34*q);
    float trail=exp(-abs(d.y+d.x*.32)*1450.-max(0.,d.x)*8.)*step(0.,d.x);
    c+=(vec3(.29,.76,1.1)*trail+.72*sparkle(d))*S(.0,.4,q)*(1.-S(.93,1.66,q));
 }
 return c*(1.-.41*dot(orig,orig));
}
vec3 destination(vec2 p,vec3 c,float u){
 float arrival=ease((u-2.24)/.54);
 float expand=ease((u-3.32)/1.16);
 float lift=ease((u-4.50)/1.06);
 float progress=ease((u-4.97)/1.62);
 vec2 pt=p+vec2(0.,.011+.143*lift);
 float aura=exp(-abs(pt.y)*(9.+8.*expand));
 c*=1.-.53*aura*arrival;
 c+=vec3(.014,.107,.253)*aura*arrival;
 float a=1.14;
 float shimmer=exp(-abs(pt.x-(-.39+.78*ease((u-2.55)/.98)))*26.)*(1.-expand);
 float flash=exp(-abs(pt.x-(-.72+1.44*ease((u-3.61)/1.41)))*15.)*expand;
 vec3 type=mix(vec3(1.1,1.14,1.23),vec3(.57,.76,.98),S(.43,.75,pt.y*9.6/a+.5));
 for(int i=0;i<3;i++){
    float j=float(i);
    float ax=i==0?323.5:i==1?963.5:2148.5;
    float start=i==0?381.:i==1?1008.:2195.;
    float end=i==0?868.:i==1?2051.:2806.;
    float settle=ease((u-2.23-.05*j)/.55);
    float factor=mix(3.60,1.,ease((u-3.30)/1.02))*(.74+.26*settle);
    float x=mix((j-1.)*(.194+.055*(1.-settle)),(ax-1536.)*a/3072.,expand);
    vec2 v=pt-vec2(x,.035*(1.-settle));
    vec2 uv0=vec2(ax,151.)+v*3072./(a*factor);
    vec4 initial=texture(sampler2D(stitle,linearSampler),clamp(uv0/vec2(3072.,320.),0.,1.));
    float mask=initial[i]*settle;
    float sheen=S(-.062,.049,v.y/factor*3.1);
    vec3 metal=mix(vec3(1.27,1.42,1.57),vec3(.32,.68,1.18),sheen);
    metal+=vec3(.75,.92,1.)*shimmer;
    float light=exp(-length(v*vec2(1.,.72))*14.)*(1.-expand)*settle;
    c+=vec3(.046,.22,.46)*light;
    c=mix(c,mix(metal,type+vec3(.77,.91,.98)*flash,expand),mask);
    float wave=ease((u-3.55-j*.068)/.905);
    float stretch=mix(.72,1.,wave);
    float offset=.5*(factor-1.)*(start-ax);
    vec2 uv1=vec2(start+(v.x*3072./a-(start-ax)-offset)/stretch,151.+pt.y*3072./a+8.8*(1.-wave));
    float tail=texture(sampler2D(stitle,linearSampler),clamp(uv1/vec2(3072.,320.),0.,1.)).a;
    float at=(uv1.x-start)/(end-start);
    float reveal=wave*1.14-at;
    float visibility=S(0.,.135,reveal)*step(0.,at)*step(at,1.);
    c=mix(c,type+vec3(.77,.91,.98)*flash,visibility*tail);
    vec2 front=vec2(x+(start-ax+offset+stretch*(end-start)*wave)*a/3072.,.016);
    c+=glint((pt-front)*vec2(1.4,1.))*sin(wave*3.141592)*.43;
 }
 float line=exp(-abs(pt.y-.067)*1087.)+.12*exp(-abs(pt.y-.067)*116.);
 float len=.56*ease((u-3.80)/1.22);
 c+=mix(vec3(.23,.66,1.),vec3(.91,.57,.97),S(-.4,.4,pt.x))*line*(1.-S(max(0.,len-.19),len+.003,abs(pt.x)))*expand;
 c+=glint(vec2(abs(pt.x)-len,pt.y-.067))*sin(3.14159*ease((u-3.80)/1.22))*.9;
 if(progress>0.){
    float scale=.82+.17*lift+.034*ease((u-5.8)/1.09);
    vec2 v=p-vec2(.043,.13);
    vec2 st=v/(vec2(1.065,.345)*scale)+.5;
    vec4 ink=texture(sampler2D(brand,linearSampler),vec2(st.x,st.y*.78+.11));
    float reveal=S(-.012,.076,progress*1.1-st.x);
    vec3 col=mix(vec3(.46,.93,1.32),vec3(.062,.44,1.29),S(.17,.8,st.y));
    col=mix(col,vec3(.82,.56,1.32),S(.34,.95,st.x)*S(.21,.98,st.y));
    float beam=exp(-abs(st.x+.155*st.y-(-.28+1.72*ease((u-5.78)/1.15)))*21.);
    col+=vec3(1.,.83,.77)*beam;
    c+=reveal*vec3(.062,.31,1.01)*(ink.z*.84+ink.a*1.17);
    c=mix(c,col,ink.g*reveal);
    c+=sparkle((st-vec2(.975*progress,.62-.37*progress))*vec2(1.06,.34))*ink.a*1.34*step(.01,progress)*(1.-S(.85,1.,progress));
    c+=sparkle((st-vec2(.655,.16))*vec2(1.06,.34))*exp(-abs(u-6.57)*6.)*1.9;
 }
 float hit=exp(-abs(u-6.62)*5.43);
 c+=vec3(.22,.55,1.)*hit*(.075+.74*exp(-abs(p.y+.088)*366.-abs(p.x)*2.));
 return c;
}
vec3 ending(vec3 c,vec2 p){
 if(t<=58.95)return c;
 float u=t-58.95;
 vec3 sky=skyward(p,u);
 vec2 v=vec2(uv.x,1.-uv.y);
 vec3 cubes=texture(sampler2D(fragments,linearSampler),v).rgb;
 cubes+=.77*texture(sampler2D(starsglow,linearSampler),v).rgb;
 if(t>=63.1)cubes=vec3(0.);
 cubes=mix(cubes,1.-exp(-cubes*1.25),S(.52,1.3,u));
 sky*=.27+.73*S(.71,2.7,u);
 c=mix(c,sky+cubes,ease((u-.14)/.55));
 if(u>2.2)c=destination(p,c,u);
 return c;
}
void main(){
 vec2 sampleUV=vec2(uv.x,1.-uv.y);
 vec2 center=(uv-vec2(.5,.523))*vec2(1.5,1.);
 vec3 c=vec3(0);
 if(flight.pass.w<1.5)c=texture(sampler2D(frame,linearSampler),sampleUV).rgb;
 else for(int i=0;i<4;i++) c+=.25*texture(sampler2D(frame,linearSampler),sampleUV+vec2(float(i%2)-.5,float(i/2)-.5)*vec2(.000337,.000505)).rgb;
 vec3 bloom=texture(sampler2D(blurred,linearSampler),sampleUV).rgb;
 c+=bloom*.68;
 for(int i=1;i<=5 && flight.pass.w>=1.5;i++){
    vec2 shift=vec2(.0064*float(i),0.);
    c+=.035*(texture(sampler2D(blurred,linearSampler),sampleUV+shift).rgb+texture(sampler2D(blurred,linearSampler),sampleUV-shift).rgb);
 }
 c=1.-exp(-max(vec3(0),c-vec3(.014,.013,.024))*1.32);
 c*=1.-.55*dot(center,center);
 float logo=(1.-ease((t-3.89)/.91));
 if(logo>0.){
   float opening=1.-ease(t/2.95);
   vec2 anchor=center-vec2(.132,.073)*opening;
   c*=1.-logo*(.82-.14*opening)*exp(-dot(anchor,anchor)*(3.+1.72*opening));
   c*=1.+.23*opening;
   c=mix(c,title(anchor*(1.35-.104*opening),c),logo);
 }
 c=captions(c,center);
 float fade1=ease((t-17.26)/.74)*(1.-ease((t-20.42)/.76));
 float fade2=ease((t-21.42)/1.)*(1.-ease((t-29.18)/1.16));
 c*=1.-fade1*.90*(1.-S(.25,.49,uv.x))*exp(-pow(abs(uv.y-.516)*2.22,4.));
 c*=1.-fade2*.93*S(.30,.55,uv.x)*exp(-pow(abs(uv.y-.523)*2.06,6.));
 if(fade1>0.){
    // Center the portrait, caption and name on the same axis.
    float x=.190-.058*(1.-fade1);
    vec2 anchor=vec2(x,.348+.036*(1.-fade1));
    vec2 size=vec2(.222,.333);
    vec2 delta=(uv-anchor)*vec2(1.5,1.);
    c+=vec3(.035,.18,.4)*exp(-dot(delta,delta)*77.)*fade1;
    vec4 portrait=card(avatar,anchor-.5*size,size);
    c=mix(c,portrait.rgb,portrait.a*fade1);
    vec2 origin=vec2(x-.122,.461);
    vec2 typeSize=vec2(.435,.3822);
    vec4 txt=card(author,origin+vec2(uv.y<.613?.023:0.,0.),typeSize);
    c=mix(c,txt.rgb,txt.a*fade1);
    float len=ease((t-17.64)/1.3);
    vec2 v=uv-vec2(x-.112,.768);
    c+=vec3(.93,.65,.29)*exp(-abs(v.y)*1260.)*fade1*(1.-S(.0,.224*len+.0001,v.x))*step(0.,v.x);
    c+=sparkle((v-vec2(.224*len,0.))*vec2(1.5,1.))*sin(len*3.14159)*.91*fade1;
 }
 if(fade2>0.){
    // Nine equal atlas rows: heading, seven supporters and closing line.
    const float top=.145;
    const float rowHeight=.084;
    float line=clamp(floor((uv.y-top)/rowHeight),0.,8.);
    float k=ease((t-21.47-line*.192)/.90);
    vec2 origin=vec2(.505+.064*(1.-k),top);
    vec4 txt=card(group,origin,vec2(.462,9.*rowHeight));
    c=mix(c,txt.rgb,txt.a*fade2*k);
    vec2 v=uv-origin-vec2(.016,8.*rowHeight+.014);
    c+=vec3(.92,.66,.28)*exp(-abs(v.y)*1425.)*fade2*(1.-S(0.,.39,v.x))*step(0.,v.x)*S(23.15,24.01,t);
 }

 c=theater(c,center);
 c=ending(c,center);
 vec4 key=card(back,vec2(.921,.943),vec2(.063,.0312));
 c=mix(c,key.rgb,key.a*.88*(1.-S(58.,59.,t)));
 c*=(1.-S(66.45,67.96,t));
 frag=vec4(c,1.);
}


