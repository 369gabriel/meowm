# Rices

Five looks for meowm, each a wallpaper, a color theme for meowm and its bar,
and matching terminal colors. They are what the screenshots in the main
README show.

| Rice | Colors | Layout | Wallpaper |
|---|---|---|---|
| [cosmic](cosmic.toml) | Catppuccin Mocha | master-stack | Webb's Cosmic Cliffs |
| [kanagawa](kanagawa.toml) | Kanagawa | centered-master, bar at the bottom, square corners | Hokusai's Great Wave |
| [komona](komona.toml) | Gruvbox | grid | Pepper&Carrot, Komona sunset |
| [healer](healer.toml) | Nord | master-stack | Pepper&Carrot, the Healer's school |
| [rendezvous](rendezvous.toml) | Rosé Pine Dawn (light) | scrolling, focused column centered | Pepper&Carrot, The rendezvous |

## Trying one

1. Download its wallpaper (links below) into `~/Pictures/Wallpapers/`, with
   the name the rice's `[wallpaper] path` uses.
2. Copy the rice's sections into `~/.config/meowm/meowm.toml`, replacing the
   ones you already have. meowm and the bar change as soon as you save.
3. For the terminal colors, use `foot/<rice>.ini`: `foot -c foot/komona.ini`,
   or `include=` it from your `foot.ini`.

You can also pick the wallpaper from Settings (Mod+S), on the Wallpaper
page, once the files are in `~/Pictures/Wallpapers`.

## Wallpapers and credits

The wallpapers are not in this repository. All of them can be shared, with
the credit given here.

| File | Work | Author | License |
|---|---|---|---|
| `cosmic-cliffs.jpg` | [Cosmic Cliffs in the Carina Nebula](https://esawebb.org/images/weic2205a/) | NASA, ESA, CSA, and STScI | [CC BY 4.0](https://esawebb.org/copyright/) |
| `great-wave.jpg` | [The Great Wave off Kanagawa](https://commons.wikimedia.org/wiki/File:Tsunami_by_hokusai_19th_century.jpg) (c. 1831) | Katsushika Hokusai | Public domain |
| `komona-sunset.jpg` | [Komona sunset (dark)](https://www.peppercarrot.com/0_sources/0ther/wallpapers/hi-res/2018-06-03_Komona-sunset-dark_by-David-Revoy.jpg) | David Revoy, [Pepper&Carrot](https://www.peppercarrot.com) | [CC BY 4.0](https://www.peppercarrot.com/en/license/index.html) |
| `healer.jpg` | [Episode 38, The Healer (landscape)](https://www.peppercarrot.com/0_sources/0ther/wallpapers/hi-res/2023-04-26_Episode-38-The-Healer-landscape_by-David-Revoy.jpg) | David Revoy, Pepper&Carrot | CC BY 4.0 |
| `rendezvous.jpg` | [The rendezvous](https://www.peppercarrot.com/0_sources/0ther/wallpapers/hi-res/2018-03-30_The-rendezvous_by-David-Revoy.jpg) | David Revoy, Pepper&Carrot | CC BY 4.0 |

The settings screenshot also shows these Pepper&Carrot wallpapers by David
Revoy (CC BY 4.0), all on the
[Pepper&Carrot wallpapers page](https://www.peppercarrot.com/en/wallpapers/index.html):
Rain City, The after rain smell, Point of View, Spooky Cute House, Autumn
Run, Asleep, and the Save Point concept art.

The terminals in the screenshots run fastfetch, cbonsai, tty-clock,
pipes-rs and Neovim.
