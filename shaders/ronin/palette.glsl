vec3 spectralColor(float x, float rightSide){
    // Offset the two color runs so each shoulder catches a different hue.
    x = mix(x, 0.80-x*0.88,rightSide);
    float tinted = texture(iChannel0,vec2(511.5/512.,.5)).r;
    if(tinted>.5){
        vec3 hue=mix(u_primary,u_secondary,smoothstep(.04,.48,x));
        hue=mix(hue,u_tertiary,smoothstep(.48,.84,x));
        return mix(hue,hue/max(.16,max(hue.r,max(hue.g,hue.b))),.68)+vec3(.025);
    }
    vec3 teal=vec3(.006,.98,1.),blue=vec3(.055,.25,1.),purple=vec3(.57,.059,1.),pink=vec3(1.,.026,.49),red=vec3(1.,.19,.079),gold=vec3(1.,.79,.075);
    vec3 c=mix(teal,blue,smoothstep(.04,.18,x));
    c=mix(c,purple,smoothstep(.16,.3,x));
    c=mix(c,pink,smoothstep(.28,.413,x));
    c=mix(c,red,smoothstep(.4,.507,x));
    c=mix(c,gold,smoothstep(.48,.62,x));
    c=mix(c,vec3(.026,1.,.62),smoothstep(.59,.755,x));
    return mix(c,blue,smoothstep(.73,.987,x));
}

