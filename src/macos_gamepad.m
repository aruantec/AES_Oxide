#import <GameController/GameController.h>
#include <stdint.h>

// Keep in sync with mapping/macos.rs. Identity is compared only, never
// dereferenced by Rust. GCController owns the connected controller objects.
typedef struct {
    uintptr_t identity;
    float sticks[4];
    uint16_t held;
    char name[96];
} AESPad;

size_t aes_read_gamepads(AESPad *out, size_t capacity) {
    @autoreleasepool {
        size_t count = 0;
        for (GCController *controller in GCController.controllers) {
            if (count == capacity) break;
            GCExtendedGamepad *p = controller.extendedGamepad;
            if (!p) continue;
            AESPad *pad = &out[count++];
            pad->identity = (uintptr_t)(__bridge void *)controller;
            NSString *name = controller.vendorName ?: @"Gamepad";
            if (@available(macOS 10.15, *)) name = controller.productCategory ?: name;
            snprintf(pad->name, sizeof(pad->name), "%s", name.UTF8String);
            // Apple's A/B/X/Y are physical south/east/west/north even on
            // controllers with Nintendo legends. AES maps by position.
            GCControllerButtonInput *buttons[16] = {
                nil, nil, nil, nil,
                p.dpad.up, p.dpad.right, p.dpad.down, p.dpad.left,
                p.leftTrigger, p.rightTrigger, p.leftShoulder, p.rightShoulder,
                p.buttonY, p.buttonB, p.buttonA, p.buttonX
            };
            if (@available(macOS 10.15, *)) {
                buttons[0] = p.buttonOptions;
                buttons[1] = p.leftThumbstickButton;
                buttons[2] = p.rightThumbstickButton;
                buttons[3] = p.buttonMenu;
            }
            pad->held = 0;
            for (unsigned i = 0; i < 16; ++i)
                if (buttons[i].isPressed) pad->held |= (uint16_t)(1u << i);
            pad->sticks[0] = p.leftThumbstick.xAxis.value;
            pad->sticks[1] = p.leftThumbstick.yAxis.value;
            pad->sticks[2] = p.rightThumbstick.xAxis.value;
            pad->sticks[3] = p.rightThumbstick.yAxis.value;
        }
        return count;
    }
}
