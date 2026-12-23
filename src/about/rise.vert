layout(binding=1) uniform sampler linearSampler;
layout(binding=2) uniform texture2D city;
#define t flight.timeline.x
layout(location=0) out vec3 rgb;
layout(location=1) out vec3 norm;
layout(location=2) out vec2 local;
layout(location=3) out float lum;
layout(location=4) out float alpha;
float random2(vec2 a){vec3 v=fract(a.xyx*vec3(.1031,.11369,.13787));v+=dot(v,v.yzx+19.19);return fract((v.x+v.z)*v.y);}
mat3 rx(float a){return mat3(1.,0.,0.,0.,cos(a),sin(a),0.,-sin(a),cos(a));}
mat3 ry(float a){return mat3(cos(a),0.,-sin(a),0.,1.,0.,sin(a),0.,cos(a));}
float ease(float x){x=clamp(x,0.,1.);return x*x*x*(x*(x*6.-15.)+10.);}
void main(){
 int i=int(gl_InstanceIndex); int id=int(gl_VertexIndex)%6;
 vec2 grid=vec2(162.,108.);
 vec2 cell=vec2(i%162,i/162);
 vec2 coord=(cell+.5)/grid;
 float a=random2(cell),b=random2(cell+63.72),c=random2(cell-7.);
 vec2 orig=(coord-.5)*vec2(1.5,1.);
 float gust=.24*sin(orig.x*7.+.92)+.14*sin(orig.x*17.+orig.y*2.);
 float start=59.59+(.5-orig.y)*.71+.28*a+gust*.61;
 float dt=max(0.,t-start);
 float release=ease(dt/.76),age=dt/(1.69+b*1.11);
 float u=smoothstep(59.18,59.95,t);
 vec2 texel=1./grid;
 vec3 sampled=vec3(0);
 for(int j=0;j<4;j++)sampled+=textureLod(sampler2D(city,linearSampler),coord+vec2(float(j%2)-.5,float(j/2)-.5)*texel*.52,0).rgb*.25;
 vec3 base=1.-exp(-max(vec3(0),sampled-vec3(.014,.013,.024))*1.41);
 vec3 tint=mix(vec3(.08,.85,1.66),vec3(.64,.22,1.72),a);
 if(b>.86)tint=vec3(1.31,.38,.91);
 if(c>.947)tint=vec3(1.42,.97,.44);
 float hot=pow(a,5.);
 rgb=mix(base,tint*(.21+.48*b),smoothstep(.02,.8,release)*.75);
 float gap=(1.-.14*u);
 float scale=gap*(1.-ease(age)*.96)*mix(1.,.34+.95*hot,release);
 vec3 center=vec3(orig,0.);
 center.z+=release*(.64*c-.52)+dt*(c-.6)*.16;
 center.y+=pow(age,1.64)*1.44+release*(b-.52)*.28;
 center.x+=release*(.079*sin(3.*age+orig.y*5.+a*1.8)+.06*(a-.5))-.44*age*orig.x;
 vec2 corners=vec2(id==1||id==2||id==4?1.:-1.,id==2||id==4||id==5?1.:-1.);
 local=corners;
 vec3 d,n;
 int f=int(gl_VertexIndex)/6;
 float side=f%2==0?1.:-1.;
 if(f<2){d=vec3(corners,side);n=vec3(0.,0.,side);}
 else if(f<4){d=vec3(side,corners);n=vec3(side,0.,0.);}
 else{d=vec3(corners.x,side,corners.y);n=vec3(0.,side,0.);}
 mat3 spin=ry(dt*(1.9+5.*b))*rx(dt*(.36+a*.45));
 norm=spin*n;
 float stretch=1.+(.2+6.*hot*hot)*sin(3.14159*release);
 vec3 pt=center+(spin*vec3(d.xy,d.z*u))*vec3(1.,stretch,1.)*scale*.5/108.;
 float depth=1.-pt.z/1.53;
 gl_Position=vec4(pt.xy*vec2(1./.75,2.),-pt.z*.59*depth,depth);
 lum=sin(3.14159*release)*(.19+.76*hot)+release*.19;
 alpha=1.-smoothstep(.61,.98,age);

 gl_Position.y = -gl_Position.y;
 gl_Position.z = (gl_Position.z + gl_Position.w) * 0.5;
}

