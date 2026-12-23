layout(binding=1) uniform sampler linearSampler;
layout(binding=2) uniform texture2D src;
#define axis flight.pass.yz
#define first (flight.pass.w > 0.)
layout(location=0) in vec2 uv;
layout(location=0) out vec4 frag;
void main(){
vec3 c=vec3(0.); float total=0.;
for(int i=-8;i<=8;i++){
 float w=exp(-float(i*i)/19.);
 vec3 g=texture(sampler2D(src,linearSampler),vec2(uv.x,1.-uv.y)+axis*float(i)).rgb;
 if(first)g=max(g-.31,0.);
 c+=w*g;total+=w;
}
frag=vec4(c/total,1.);
}