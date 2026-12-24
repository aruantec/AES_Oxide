#import <MediaPlayer/MediaPlayer.h>

// MediaPlayer retains the blocks. No block holds a pointer into Rust app state.
extern void aes_remote_command(int command);
static NSArray *targets;

static NSArray *commands(void) {
    MPRemoteCommandCenter *c = MPRemoteCommandCenter.sharedCommandCenter;
    return @[c.togglePlayPauseCommand, c.playCommand, c.pauseCommand,
             c.stopCommand, c.nextTrackCommand, c.previousTrackCommand];
}

void aes_install_remote(void) {
    NSMutableArray *tokens = [NSMutableArray array];
    for (MPRemoteCommand *command in commands()) {
        int index = (int)tokens.count;
        id token = [command addTargetWithHandler:^MPRemoteCommandHandlerStatus(MPRemoteCommandEvent *event) {
            (void)event;
            aes_remote_command(index);
            return MPRemoteCommandHandlerStatusSuccess;
        }];
        [tokens addObject:token];
        command.enabled = YES;
    }
    targets = tokens;
}

void aes_remove_remote(void) {
    NSArray *all = commands();
    for (NSUInteger i = 0; i < targets.count; ++i) {
        [all[i] removeTarget:targets[i]];
    }
    targets = nil;
}

void aes_now_playing(const char *title, const char *artist, const char *album,
                     double elapsed, double duration, int playing) {
    MPNowPlayingInfoCenter *center = MPNowPlayingInfoCenter.defaultCenter;
    if (!title) {
        center.playbackState = MPNowPlayingPlaybackStateStopped;
        center.nowPlayingInfo = nil;
        return;
    }
    NSMutableDictionary *info = [@{
        MPMediaItemPropertyTitle: @(title),
        MPMediaItemPropertyArtist: @(artist),
        MPMediaItemPropertyAlbumTitle: @(album),
        MPNowPlayingInfoPropertyElapsedPlaybackTime: @(elapsed),
        MPNowPlayingInfoPropertyPlaybackRate: @(playing ? 1.0 : 0.0)
    } mutableCopy];
    if (duration > 0) info[MPMediaItemPropertyPlaybackDuration] = @(duration);
    center.nowPlayingInfo = info;
    center.playbackState = playing ? MPNowPlayingPlaybackStatePlaying : MPNowPlayingPlaybackStatePaused;
}
