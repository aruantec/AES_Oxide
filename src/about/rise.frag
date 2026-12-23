layout(location=0) in vec3 norm;
layout(location=1) in vec3 rgb;
layout(location=2) in vec2 local;
layout(location=3) in float lum;
layout(location=4) in float alpha;
layout(location=0) out vec4 frag;
void main(){
 vec3 n=normalize(norm);
 float edge=max(abs(local.x),abs(local.y));
 vec3 c=rgb*(.62+.38*abs(n.z)+.37*max(0.,n.y)+lum);
 c+=vec3(.48,.84,1.28)*lum*(.41+smoothstep(.78,.97,edge));
 frag=vec4(c*alpha,1.);
}
