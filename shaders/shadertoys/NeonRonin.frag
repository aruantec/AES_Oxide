// Neon Ronin · rainy skyline and flame-tipped audio bars.
// AES supplies 41 log bands at the start of iChannel0 and a tint flag at 511.
float hash(vec2 p){
    vec3 a=fract(vec3(p.xyx)*vec3(.1031,.103,.0973));
    a+=dot(a,a.yzx+33.33);return fract((a.x+a.y)*a.z);
}
float noise(vec2 p){
    vec2 i=floor(p),f=fract(p); f=f*f*(3.-2.*f);
    return mix(mix(hash(i),hash(i+vec2(1,0)),f.x),mix(hash(i+vec2(0,1)),hash(i+vec2(1,1)),f.x),f.y);
}
float sat(float f){return clamp(f,0.,1.);}
void mainImage(out vec4 frag, in vec2 fc){
    vec2 uv=fc/iResolution.xy;
    vec3 energy=vec3(u_aesPulse,u_aesMid,u_aesHigh);
    float t=iTime;
    float rightSide=step(.5,uv.x);
    vec2 q=vec2(uv.x,1.-uv.y);
    vec2 coord=(q-.5)*.972+.5+vec2(.004*sin(t*.52),.002*sin(t*.63));
    // Follow the receding edge of the wet roof in the city texture.
    float horizon=.812+.044*(coord.x-.5);
    float pool=smoothstep(horizon,horizon+.04,coord.y);
    float ripple=noise(vec2(q.x*20.,q.y*409.+t*3.))-.5;
    coord.x+=.004*pool*ripple;
    vec3 col=texture(iChannel1,coord).rgb*vec3(.74,.67,.85);
    float w=2.*min(q.x,1.-q.x);
    float center=.477;
    float y=uv.y-center;
    float x=w*41.;
    float colId=floor(x);
    float idx=(colId+.5)/41.;
    float f=.95-.975*idx;
    float amp=texture(iChannel0,vec2(clamp(f*41.,.5,40.5)/512.,.5)).r;
    amp=mix(amp,amp*amp,.49)*(.86+.21*hash(vec2(colId,3.)));
    float bass=energy.x;
    float band=mix(energy.z,energy.y,smoothstep(.14,.37,idx));
    band=mix(band,bass,smoothstep(.38,.72,idx));
    float h=.022+.271*amp+.041*band+.034*bass;
    float fx=fract(x)-.5;
    float dist=abs(fx);
    float core=1.-smoothstep(.304,.369,dist);
    float glow=exp(-dist*dist*4.);
    float edge=smoothstep(0.,.122,w);
    float a=abs(y)/(y<0.?h*.69:h);
    float body=(1.-smoothstep(.03,1.08,a));
    vec3 color=spectralColor(idx,rightSide);
    float base=exp(-abs(y)*18.);
    float b=exp(-a*1.65);
    vec3 light=color*((core*(.48*body+.38*b+.16*base)+.29*b+.22*glow*body)*(.92+.36*band));
    light+=base*color*.15+base*core*vec3(.27,.18,.27)*(.36+bass);
    // Turbulence rides above the hot edge of each individual band.
    if(y>0. && y<.47){
        vec2 p=vec2(q.x*98.,y*14.-t*3.4);
        float n=noise(p+vec2(1.7*noise(p*.74),0.))*.61+noise(p*2.8+vec2(.2,t*.55))*.27+noise(p*5.2)*.12;
        float flicker=1.-smoothstep(.46,1.38,a);
        float tongue=exp(-abs(fx+.84*(n-.5)*a)*4.5);
        float burn=smoothstep(.18,.58,a)*flicker*smoothstep(.12,.77,n)*tongue;
        light+=color*(1.15+.93*energy.z)*burn;
        light+=mix(color,vec3(1.,.63,.18),.38)*exp(-abs(a-.78-.51*(n-.56))*17.)*tongue*(.19+energy.z*.44);
    }
    col*=1.-edge*.51*exp(-abs(y)*5.);
    col+=light*edge*.79;
    col+=spectralColor(w,rightSide)*edge*(.11+.13*energy.x)*exp(-abs(y)*8.4);
    // Project the same columns onto the floor. Stronger bands reach farther
    // into the foreground. Short horizontal ripples break up the reflection.
    if(pool>0.){
        float depth=sat((coord.y-horizon)/(1.-horizon));
        float ripples=noise(vec2(q.x*32.+t*.21,q.y*161.-t*1.6));
        float wave=ripple*.84+(ripples-.5)*.51;
        float tip=sat(.12+h*2.35);
        float reach=1.-smoothstep(tip*.45,tip+.28,depth+.13*wave);
        float streak=abs(fract(x+wave*(.36+1.23*depth))-.5);
        float shaft=1.-smoothstep(.10,.51,streak);
        float wet=smoothstep(.15,.83,ripples+.52*ripple);
        float shine=dot(col,vec3(.24,.42,.34));
        vec3 reflection=color*edge*(.22+.69*amp+.22*band+.17*bass);
        float glints=(.12+.88*wet)*(.18+.82*shaft);
        col=mix(col,vec3(shine),.54*pool*edge);
        col+=pool*reflection*(.08+reach*(.10+.59*glints)+shine*1.04);
    }
    // Rising sparks and a second, deeper layer of rain.
    for(int k=0;k<2;k++){
        float fk=float(k);
        vec2 cell=vec2(q.x*(61.+fk*28.),y*4.-t*(.55+fk*.22));
        cell.x+=.43*sin(cell.y*.8+t*.91);
        vec2 id=floor(cell);
        float seed=hash(id);
        vec2 v=fract(cell)-.14-.72*vec2(seed,hash(id+33.));
        float spark=length(v*vec2(14.,55.));
        col+=color*(exp(-spark*3.6)+.19*exp(-spark*1.4))*step(.42,seed)*edge*smoothstep(.01,.12,y)*(1.-smoothstep(.18,.48,y))*(.44+energy.z);
        vec2 rain=vec2((q.x+.074*q.y)*(233.+fk*131.),q.y*9.-t*(6.+2.*fk));
        float rand=hash(floor(rain));
        vec2 rc=fract(rain)-.5;
        col+=vec3(.52,.67,1.)*exp(-abs(rc.x)*18.-abs(rc.y)*7.)*.11*step(.84,rand);
    }
    col-=.57*max(col-.80,vec3(0.));
    frag=vec4(col,1.);
}
