layout(location=0) out vec2 uv;
void main(){
vec2 p=vec2((gl_VertexIndex<<1)&2,gl_VertexIndex&2);
uv=vec2(p.x,1.-p.y);
gl_Position=vec4(p*2.-1.,0.,1.);

 gl_Position.y = -gl_Position.y;
 gl_Position.z = (gl_Position.z + gl_Position.w) * 0.5;
}
