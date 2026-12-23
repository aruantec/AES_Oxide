#define eye vec3(flight.right_x.w,flight.up_y.w,flight.forward_z.w)
#define cam mat3(flight.right_x.xyz,flight.up_y.xyz,flight.forward_z.xyz)
#define focal flight.timeline.w
#define t flight.timeline.y
#define b flight.timeline.z
#define mirror flight.pass.x
#define floorOn (flight.pass.x > 0.)
layout(location=0) in vec3 origin;
layout(location=1) in vec3 side;
layout(location=2) in vec3 up;
layout(location=3) in vec3 mat;
layout(location=0) out vec3 world;
layout(location=1) out vec3 material;
layout(location=2) out vec3 norm;
layout(location=3) out vec2 st;
layout(location=4) out vec2 extent;
float offset(float z){return 12.*sin(z*.013)+4.5*sin(z*.024);}
void main(){
 int id=int(gl_VertexIndex)%6;
 st=vec2(id==1||id==2||id==4?1.:0.,id==2||id==4||id==5?1.:0.);
 if(origin.z<eye.z-55.||origin.z>eye.z+235.+120.*flight.pass.w|| (mirror<0. && origin.y>155.)){
    gl_Position=vec4(0.,0.,2.,1.);return;
 }
 vec3 p=origin+st.x*side+st.y*up;
 if(mat.x==7.)p.x=mod(origin.x+170.+t*mat.z*29.,340.)-170.+st.x*side.x;
 p.x+=offset(p.z);
 world=p;
 p.y*=mirror;
 vec3 v=cam*(p-eye);
 gl_Position=vec4(v.xy*vec2(focal/1.5,focal)-vec2(0.,.047*v.z),v.z*1.00013-.14,v.z);
 extent=vec2(length(side),length(up));material=mat;norm=normalize(cross(side,up));

 gl_Position.y = -gl_Position.y;
 gl_Position.z = (gl_Position.z + gl_Position.w) * 0.5;
}

