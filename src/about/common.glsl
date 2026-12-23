#version 450
layout(binding=0) uniform Flight {
    vec4 right_x, up_y, forward_z;
    vec4 timeline;  // seconds, flight time, bass envelope, focal length
    vec4 pass;      // reflection sign, blur step x/y, threshold
} flight;
