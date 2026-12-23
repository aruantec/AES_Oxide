layout(binding=1) uniform sampler linearSampler;
layout(binding=2) uniform texture2D reflection;
#define eye vec3(flight.right_x.w,flight.up_y.w,flight.forward_z.w)
#define cam mat3(flight.right_x.xyz,flight.up_y.xyz,flight.forward_z.xyz)
#define focal flight.timeline.w
#define t flight.timeline.y
#define b flight.timeline.z
#define mirror flight.pass.x
#define floorOn (flight.pass.x > 0.)
layout(location=0) in vec2 uv;
layout(location=0) out vec4 frag;
#include_lights
void main(){
 vec2 screen=vec2(uv.x,1.-uv.y);
 vec3 ray=normalize(transpose(cam)*vec3((screen-vec2(.5,.4765))*vec2(3.,2.),focal));
 vec3 sun=normalize(vec3(-.155,.162,1.));
 float d=distance(ray,sun);
 float h=ray.y;
 vec3 horizon=mist(ray);
 vec3 c=mix(horizon,vec3(.019,.006,.072),S(.0,.44,h));
 c=mix(c,vec3(.002,.003,.021),S(.29,.81,h));
 c+=vec3(.69,.055,.207)*exp(-d*d*13.);
 c+=vec3(.76,.11,.214)*exp(-abs(d-.145)*22.)*.61;
 vec2 g=ray.xy*164.;
 float star=hash(floor(g));
 c+=vec3(.78,.89,1.)*pow(star,16.)*(1.-S(.018,.19,length(fract(g)-.5)))*S(.14,.46,h)*(.66+.34*sin(t*3.+star*159.));
 float blade=1.-S(.0,.216,h);
 float slit=S(.84*blade,.84*blade+.034,fract(h*71.+t*.046));
 vec3 sunset=mix(vec3(1.48,.016,.48),vec3(1.66,.68,.138),S(.052,.302,h));
 c=mix(c,sunset,(1.-S(.142,.144,d))*mix(slit,1.,S(.174,.216,h)));
 c+=vec3(.23,.05,.077)*exp(-abs(h-.211)*433.)*exp(-abs(ray.x+.16)*3.);
 if(h<0. && floorOn){
    vec3 pt=eye-ray*(eye.y/h);
    float dst=distance(pt,eye);
    float x=pt.x-curve(pt.z);
    vec2 p=vec2(x,pt.z);
    float cracks=noise(p*vec2(1.2,12.))*.28+noise(p*vec2(5.,41.))*.54+noise(p*vec2(12.,94.))*.18;
    float puddle=noise(p*vec2(.83,1.04)+1.2);
    vec2 a=screen+vec2(cracks-.53,noise(p*vec2(4.,62.))-.5)*vec2(.011,.052)*(.4+puddle)*(1.-S(14.,55.,dst));
    vec3 spec=vec3(0);
    if(flight.pass.w<.5) spec=mix(cyan,pink,.5+.5*sin(pt.z*.19))*.24;
    else if(flight.pass.w<1.5) spec=texture(sampler2D(reflection,linearSampler),a).rgb;
    else for(int i=-4;i<=4;i++)spec+=texture(sampler2D(reflection,linearSampler),a+vec2(.00041,.0021)*i).rgb/9.;
    c=vec3(.012,.017,.041)+spec*(.32+.41*puddle+.21*cracks);
    c+=mix(cyan,pink,S(-7.,7.,x))*(.026+.11*cracks);
    float lane=abs(abs(x)-6.83);
    float line=(1.-S(.051,.108,lane));
    c+=vec3(.58,.68,.97)*line*.52;
    c+=vec3(.93,.49,.089)*(1.-S(.036,.088,abs(abs(x)-.122)))*.71;
    c+=vec3(.46,.51,.73)*(1.-S(.041,.094,abs(abs(x)-3.46)))*stripe(pt.z*.115,.21);
    c+=vec3(.49,.54,.67)*stripe(x*.646,.29)*stripe(pt.z/115.+.101,.018)*(1.-S(7.,7.14,abs(x)));
    c*=1.-.41*stripe(pt.z*.24,.006);
    c*=.81+.45*cracks;
    c=mix(c,horizon,S(28.,266.,dst));
 }
 frag=vec4(c,1);
}
