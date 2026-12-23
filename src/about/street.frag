layout(binding=1) uniform sampler linearSampler;
layout(binding=2) uniform texture2D signs;
layout(binding=3) uniform texture2D banners;
#define eye vec3(flight.right_x.w,flight.up_y.w,flight.forward_z.w)
#define cam mat3(flight.right_x.xyz,flight.up_y.xyz,flight.forward_z.xyz)
#define focal flight.timeline.w
#define t flight.timeline.y
#define b flight.timeline.z
#define mirror flight.pass.x
#define floorOn (flight.pass.x > 0.)
layout(location=0) in vec3 world;
layout(location=1) in vec3 material;
layout(location=2) in vec3 norm;
layout(location=3) in vec2 st;
layout(location=4) in vec2 extent;
layout(location=0) out vec4 frag;
#include_lights
void main(){
 vec3 ray=world-eye;
 float dist=length(ray);ray/=dist;
 float seed=material.z;
 int id=int(material.x+.01);
 int k=int(material.y+.01);
 vec3 tint=color(k);
 vec2 p=st*extent;
 float h=world.y;
 float x=world.x-curve(world.z);
 float side=abs(norm.x);
 float edge=min(min(p.x,extent.x-p.x),min(p.y,extent.y-p.y));
 float fres=1.-abs(dot(ray,norm));
 float ref=noise(vec2(p.x*.101,seed+floor(world.z/45.)*.28));
 vec3 base=vec3(.009,.013,.046)+vec3(.031,.025,.066)*side;
 vec3 c=base;
 if(id==1||id==6){
    float shop=float(id==6);
    vec2 grid=p*(id==6?vec2(.72,.263):vec2(.55+.17*fract(seed),.32+.09*fract(seed*18.)));
    float panel=hash(floor(grid/vec2(3.,1.))+seed);
    float lit=hash(floor(grid)+vec2(seed,.0));
    vec3 pane=mix(tint,vec3(.42,.65,1.14),step(.49,hash(floor(grid)+seed+16.)));
    float level=step(.51,panel)*(.13+.7*lit*lit)+.8*step(.91,lit);
    float mask=stripe(grid.x,.38)*stripe(grid.y+.06,.243+.11*shop);
    vec3 reflectTint=mix(cyan,pink,noise(vec2(world.z*.112+seed,world.y*.014)));
    c=base*(.4+ref)+reflectTint*(.08*ref*ref+fres*fres*.11);
    c+=pane*mask*(.028+.61*level)*(.65+.38*side);
    c+=tint*stripe(grid.y+.271,.023)*(.13+.23*shop);
    if(id==6){
       float den=hash(vec2(floor(p.x*.5),seed));
       c*=.47+.36*den;
       c+=tint*(.074+.37*mask)*(.21+.79*ref)+vec3(.07,.031,.011);
       c+=mask*vec3(.28,.18,.09)*stripe(p.y*2.7,.122)*step(.65,den);
       c*=1.-.44*stripe(p.y*.82,.04);
       c+=tint*stripe(p.x*.18,.032)*.27;
       if(den<.32)c*=.21;
    }
    c+=tint*(.26*exp(-edge*3.1)+.09*exp(-edge*.7));
    c+=vec3(.29,.048,.136)*S(50.,110.,h)*side*(.21+ref)*fres;
    if(fract(seed*9.)>.81)c+=tint*.52*stripe(p.x*.21,.022);
 }
 if(id==2){
    c=vec3(.021,.027,.057)*(.37+.72*ref)+tint*.041;
    c+=tint*.18*exp(-edge*5.)+.038*stripe(p.x*.57,.034);
 }
 if(id==3){
    c=tint*(1.15+.19*b+.49*ref);
    if(extent.y>5.)c+=tint*pow(.5+.5*cos(p.y*.59-t*3.5+seed),6.);
    if(extent.y<1.&&extent.x<1.&&h>30.)c*=.46+1.79*pow(.5+.5*cos(t*4.7+seed),8.);
 }
 if(id==4||id==5){
    vec2 dim=id==4?vec2(8,2):vec2(2,8);
    vec2 uv=(vec2(mod(floor(seed+.1),dim.x),floor((seed+.1)/dim.x))+vec2(st.x,1.-st.y))/dim;
    float ink=id==4?texture(sampler2D(signs,linearSampler),uv).r:texture(sampler2D(banners,linearSampler),uv).r;
    float pulse=1.+.085*sin(t*4.+seed)+.16*b;
    c=base*.39+tint*(.064+.062*exp(-edge*2.));
    c+=(tint*1.53+vec3(.19,.168,.23))*ink*pulse*(.93+.07*sin(p.y*96.+t*2.));
    if(id==5&&mod(seed,3.)<.1)c=vec3(.014,.011,.05)+tint*(.68+.21*b)*(1.-ink);
 }
 if(id==7){
    float u=seed>0.?st.x:1.-st.x;
    c=tint*(.12+u*u*1.46)+vec3(1.56,1.45,1.69)*S(.90,.99,u);
 }
 c+=mix(cyan,pink,S(-7.,7.,x))*.077*exp(-abs(h-4.)*.18);
 float f=1.-exp(-dist*.0048);
 if(id==7){
    float U=seed>0.?st.x:1.-st.x;
    c*=.12+1.24*U*U;
 }
 c=mix(c,mist(ray),f*f*(1.-S(70.,170.,h)*.59));
 c+=vec3(.13,.006,.153)*exp(-abs(h-4.)*.067)*S(24.,117.,dist);
 c=mix(c,mist(ray),S(376.,570.,dist));
 frag=vec4(c,1);
}
