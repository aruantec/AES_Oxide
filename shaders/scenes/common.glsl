// Shared by the backdrop, relief and finishing passes. The last bin is
// reserved for the "use the song palette" flag by the spectrum uploader.
float rnd(float x){return fract(sin(x*36.23+41.13)*15731.47);}
float sat(float v){return clamp(v,0.,1.);}
float bell(float v){return exp(-v*v);}
float useCover(){return style<3 ? textureLod(iChannel0,vec2(511.5/512.,.5),0.).r : 0.;}
vec3 neon(float x){
    x=sat(x);
    if(style==3)return mix(vec3(1.,.62,.29),vec3(1.,.035,.068),smoothstep(.42,.91,x));
    if(style>=4)return mix(vec3(1.,.005,.044),vec3(1.,.066,.18),x);
    if(useCover()>.5){
        vec3 hue=mix(u_primary,u_secondary,smoothstep(.03,.54,x));
        hue=mix(hue,u_tertiary,smoothstep(.5,.91,x));
        return hue/max(.24,max(hue.r,max(hue.g,hue.b)));
    }
    vec3 cyan=vec3(.032,.77,1.), pink=vec3(1.,.083,.69);
    vec3 c=mix(cyan,pink,smoothstep(.08,.51,x));
    return mix(c,style==1?vec3(1.,.59,.23):vec3(.41,.21,1.),smoothstep(.57,.96,x));
}
