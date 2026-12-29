# Protocole Lucarne

TCP. Chaque message : `type (1 octet)` · `longueur (4 octets, grand-boutiste)` · `contenu`.

- type 1 : une image H.264 Annex B (iPhone → PC)
- type 2 : un objet JSON

## Connexion

| | USB | Wi-Fi |
|---|---|---|
| Qui appelle | le PC, via usbmux | l'iPhone |
| Port | 47801 sur l'iPhone (boucle locale seulement) | 47800 sur le PC |
| Code | aucun | les 6 chiffres affichés par le PC |

L'iPhone envoie `{"t":"hello","code":"123456"}`, le PC répond `{"t":"ok"}` ou `{"t":"error","message":"…"}`.

La liaison n'est pas chiffrée : en Wi-Fi, ne l'utiliser que sur un réseau de confiance.

## Messages

- iPhone → PC, à chaque changement et toutes les 2 s :
  `{"t":"state","settings":{…},"caps":{"lenses":[…],"zoomMax":10,"torch":true},"battery":80,"hot":false}`
- PC → iPhone :
  `{"t":"set","key":"zoom","value":2.0}` · `{"t":"focus","x":0.5,"y":0.5}` · `{"t":"reset"}` · `{"t":"keyframe"}` · `{"t":"stop"}`

Les clés de `settings` sont les champs de `ios/Sources/Settings.swift`. L'iPhone fait foi : il borne les valeurs, refuse les réglages qui lui sont réservés, puis renvoie son état.
