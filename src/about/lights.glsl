vec3 cyan=vec3(.014,.73,1.52),pink=vec3(1.38,.014,.45);
vec3 color(int k){
 return k==0?cyan:k==1?pink:k==2?vec3(.44,.082,1.29):k==3?vec3(1.,.51,.112):k==4?vec3(1.41,.039,.127):vec3(.32,.54,1.19);
}
float hash(vec2 p){vec3 a=fract(vec3(p.xyx)*vec3(.1031,.103,.0973));a+=dot(a,a.yzx+33.33);return fract((a.x+a.y)*a.z);}
float noise(vec2 p){vec2 i=floor(p),f=fract(p);f=f*f*(3.-2.*f);return mix(mix(hash(i),hash(i+vec2(1.,0.)),f.x),mix(hash(i+vec2(0,1)),hash(i+1.),f.x),f.y);}
vec3 mist(vec3 v){
 float glow=exp(-abs(v.x+.18)*2.7-abs(v.y-.03)*3.9);
 return mix(vec3(.048,.061,.215),vec3(.62,.094,.344),glow);
}
float curve(float z){return 12.*sin(z*.013)+4.5*sin(z*.024);}
#define S smoothstep
float stripe(float v,float w){
 float dx=max(fwidth(v),.0001);
 return mix(1.-S(w-dx*.5,w+dx*.5,abs(fract(v)-.5)),w*2.,S(.6,1.9,dx));
}
