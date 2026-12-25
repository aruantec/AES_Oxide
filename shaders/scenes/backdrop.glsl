// The flame is anchored at the wick in column space. A shared draft and
// independent flicker keep adjacent tips moving even on a sustained note.
vec3 candleFire(float x, float y, float seed, float energy, float t){
    if(y<-.042 || y>.108)return vec3(0.);
    float phase=seed*47.7;
    float flicker=.5+.24*sin(t*9.3+phase)+.16*sin(t*16.1-phase)+.1*sin(t*23.4+phase);
    float height=(.016+.015*seed+.018*energy)*(.68+.62*flicker);
    float z=y/height;
    float v=sat(z);
    float drift=.12*sin(t*3.1)+.09*sin(6.7*t+phase-4.*v)+.05*sin(12.3*t-7.*v+phase);
    float d=abs(x-drift*v*v);
    float width=(style==4?.17:style==5?.215:.245)*sqrt(sat(v*6.))*(1.-v*v);
    float mask=smoothstep(-.08,.09,z)*(1.-smoothstep(.88,1.04,z));
    float tongue=mask*(1.-smoothstep(width*.68,width+.055,d));
    float hot=mask*bell(d*10.)*(1.-smoothstep(.21,.76,z));
    float halo=bell(d*3.9)*bell((z-.25)*1.78)*(.26+.28*flicker);
    vec3 shell=style==3?vec3(1.,.19,.015):vec3(1.,.007,.036);
    vec3 core=style==3?vec3(1.,.94,.56):vec3(1.,.53,.39);
    // An occasional hot cinder separates from the tip and cools as it rises.
    float age=fract(t*(.67+.5*seed)+phase);
    float spark=bell((y-height*.74-.047*age)*490.)*bell((x-.23*sin(phase+age*5.))*13.);
    spark*=step(.68,seed)*energy*(1.-age)*smoothstep(0.,.16,age);
    return shell*(tongue+halo)+core*(hot+.84*spark);
}

float wickHeight(float f, float right, float seed, float amp, float beat){
    float h=.009+.013*seed+amp*(.195+.07*sin(14.*f+right))+.043*beat;
    return style==3?h*(.72+.16*seed):h;
}

// Two staggered layers of hot flecks tumble, cool to gray and disappear.
// Each spark uses the FFT captured at launch, not the current bar height.
vec3 candleAsh(float x,float y,float seed,float f,float right,float t){
    vec3 light=vec3(0.);
    for(int j=0;j<2;j++){
        float layer=float(j);
        float slot=mod(floor(10.*seed)+5.*layer,10.);
        float age=fract((5.*t-slot)*.1);
        float cycle=floor((5.*t-slot)*.1);
        float key=rnd(seed*15.+cycle*19.+layer*3.);
        float tick=slot*43.+41.;
        float band=textureLod(iChannel0,vec2((tick+clamp((1.-f)*41.,.5,40.5))/512.,.5),0.).r;
        float beat=textureLod(iChannel0,vec2((tick+42.5-f)/512.,.5),0.).r;
        float h=wickHeight(f,right,seed,band*(.68+.46*seed),beat);
        float heat=sat(.82*band+.27*beat);
        float u=sat((age-.074*key)*1.09);
        float lift=.012+.012*heat+(.16+.12*key+.078*heat)*u*(1.34-.34*u);
        float dy=y-h-lift;
        if(abs(dy)>.022 || u<=0.)continue;
        float phase=key*31.+t*3.1+u*5.;
        float dx=x-(.24*sin(phase)+.093*sin(phase*1.83))*smoothstep(0.,.39,u);
        float size=(.82+.6*key-.21*layer)*(.6+.4*abs(cos(phase*1.7)));
        vec2 p=vec2(dx*(style==4?11.:style==3?14.:18.),dy*880.)/size;
        p.x+=.45*p.y*cos(phase);
        float d2=dot(p,p);
        float ember=exp(-d2)+.23*exp(-.108*d2);
        vec3 fire=style==3?vec3(1.,.51,.13):vec3(1.,.096,.055);
        vec3 ash=mix(fire,vec3(.69,.53,.54),smoothstep(.38,.86,u));
        float fade=smoothstep(.0,.08,u)*(1.-smoothstep(.57,1.,u));
        light+=ash*ember*fade*(.47+.93*heat)*(.78+.22*sin(t*13.+key*17.));
    }
    return light;
}

// FFT energy drives the skyline and its reflection from the same column.
void mainImage(out vec4 frag, in vec2 fc){
    vec2 uv=vec2(fc.x/iResolution.x,1.-fc.y/iResolution.y);
    float t=iTime;
    float bass=u_aesPulse, mid=u_aesMid;
    float horizon=style==1?.427:style==4?.44:style==5?.501:.473;
    float y=horizon-uv.y;
    float depth=max(0.,-y);
    float right=step(.5,uv.x);
    float x=1.-abs(uv.x*2.-1.);
    float water=style==4?0.:smoothstep(.002,.07,depth);
    float ripple=sin(uv.y*402.+2.1*t+sin(uv.x*51.-t)*2.)*.43
                +sin(uv.y*677.+t*3.+uv.x*14.)*.22
                +rnd(floor(uv.y*489.))-.5;
    vec2 city=uv;
    city.x+=ripple*water*(.002+.021*depth);
    city.y+=water*.002*sin(uv.y*96.+t*1.6);
    // Downward glints on the cliff waterfalls.
    if(style>=4 && uv.x>.75 && y>0.){
        city.y+=.0028*sin(uv.x*73.+uv.y*94.-5.*t)*smoothstep(.73,.88,uv.x)*smoothstep(.13,.25,uv.y);
    }
    vec3 c=textureLod(iChannel1,clamp(city,vec2(.001),vec2(.999)),0.).rgb;
    float pos=1.-abs(uv.x*2.-1.);
    float count=style==4?68.:style==5?42.:style==2?44.:style==1?40.:54.;
    float col=pos*count+water*ripple*(.25+depth*2.);
    float id=floor(col), f=(id+.5)/count;
    float seed=rnd(id+right*35.);
    float band=textureLod(iChannel0,vec2(clamp((1.-f)*41.,.5,40.5)/512.,.5),0.).r;
    float amp=band*(.68+.46*seed);
    float beat=mix(u_aesHigh,bass,f);
    float h=wickHeight(f,right,seed,amp,beat);
    float dx=abs(fract(col)-.5);
    float reflection=depth/(style==4?.46:style==3?.56:1.04);
    float a=max(y,reflection)/max(h,.001);
    float edge=1.-smoothstep(.94,1.04,a);
    float bar=1.-smoothstep(.255,.39,dx);
    float shine=bell(dx*2.7)*exp(-a*1.45);
    vec3 hue=neon(fract(f*1.52+right*.095));
    if(style==0){
        // Fine rounded capsules and soft shimmering reflections.
        bar*=1.-smoothstep(.0012,.0038,length(vec2(dx*.009,max(0.,max(y,reflection)-h+.003))));
    }else if(style==1){
        bar*=1.-smoothstep(.68,1.07,a+dx*.44);
        shine+=.78*bell((a-1.)*20.)*bell(dx*5.);
    }else if(style==2){
        bar=1.-smoothstep(.31,.43,dx);
        hue=mix(hue,vec3(1.),.26);
    }else if(style==3){
        hue=neon(.27+.5*a+.28*seed);
        bar=(1.-smoothstep(.19,.28,dx))*(.62+.23*bell(dx*5.));
        edge=1.-smoothstep(h-.001,h+.001,max(y,reflection));
        shine*=.46;
    }else if(style==4){
        bar=bell(dx*(4.+9.*a));
        edge=1.-smoothstep(.45,1.09,a);
        shine*=.65;
    }else{
        bar=1.-smoothstep(.33,.38,dx);
        edge=1.-smoothstep(.74,1.04,a);
    }
    float core=bar*edge;
    float base=exp(-abs(y)*36.);
    float line=exp(-abs(y)*520.);
    vec3 lit=hue*(core*(.65+.37*amp)+.51*shine+.35*base+.18*exp(-abs(y)*9.));
    lit+=mix(hue,vec3(1.),.82)*(.73*line+core*base*.43+.16*core*amp);
    if(style>=3){
        float tip=max(y,reflection)-h;
        float energy=sat(.71*band+.22*beat+.25*bass);
        float wick=fract(col)-.5;
        vec3 fire=candleFire(wick,tip,seed,energy,t);
        if(style==3){
            // A narrow pool of lit wax just beneath each flame.
            lit+=vec3(1.,.69,.34)*bell(dx*4.)*bell(tip*300.);
        }
        lit+=fire*(.44+.67*energy)*(y<0.?.46:1.);
    }
    lit*=mix(1.,(.29+.22*ripple)*exp(-depth*4.),water);
    lit*=.65+.35*smoothstep(.0,.14,band);
    if(style>=3 && y>.015 && pos<.8){
        lit+=candleAsh(fract(col)-.5,y,seed,f,right,t);
    }
    // Retain detail at the moon, roses and candelabra.
    if(style==3){
        float flame=bell((uv.x-.065)*14.)*bell((uv.y-.327)*12.);
        c+=flame*vec3(1.,.42,.09)*(.044+.028*sin(17.*t)+.026*sin(9.*t)+bass*.08);
        lit*=smoothstep(.09,.17,uv.x);
    }
    if(style<3){
        c*=.77;
        vec3 tint=neon(mix(.17,.65,uv.x));
        c=mix(c,dot(c,vec3(.28,.55,.17))*(.36+tint*.83),.54*useCover());
    }
    c+=lit;
    c+=hue*water*max(0.,ripple)*(.14+.24*amp)*exp(-depth*4.);
    c+=vec3(1.,.48,.5)*bell(length((uv-vec2(.73,.15))*vec2(8.,6.)))*(.026+.062*bass);
    frag=vec4(c,1.);
}
