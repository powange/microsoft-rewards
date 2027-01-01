# Accès à distance

Un petit serveur à héberger chez soi pour suivre Rewards Autoplay depuis un téléphone : points, tâches, séries, quêtes, historique, et un bouton pour demander une actualisation au PC.

Chaque personne a son compte et son PC ; personne ne voit les données des autres. L'application Windows se connecte elle-même au serveur : rien à ouvrir sur le PC. Les mots de passe, cookies et jetons Microsoft restent sur le PC ; le serveur reçoit seulement ce qu'il affiche (solde, tâches, quêtes, suivi Xbox, nom du compte).

## Installer avec Portainer et Nginx Proxy Manager

1. Dans Portainer, **Networks** : repérez le réseau du conteneur Nginx Proxy Manager (souvent `npm_default` ou `nginx-proxy-manager_default`).
2. **Stacks › Add stack › Web editor** : collez le contenu de [compose.yml](compose.yml). Dans **Environment variables**, ajoutez `NPM_NETWORK` avec le nom du réseau, puis **Deploy the stack**.
3. Dans Nginx Proxy Manager, **Add Proxy Host** :
   - Domain Names : votre adresse, par exemple `rewards.exemple.fr` ;
   - Scheme `http`, Forward Hostname `rewards-autoplay`, Forward Port `8080` ;
   - onglet SSL : un certificat, et **Force SSL**.
   - Laissez **Access List** sur « Publicly Accessible » : une protection par mot de passe du proxy bloquerait l'application.
4. Dans Portainer, ouvrez les journaux du conteneur `rewards-autoplay` : le code de première installation y est affiché. Ouvrez votre adresse, entrez ce code et créez le compte administrateur.
5. Sur le site, **Compte › Associer mon PC**. Dans l'application Windows (0.7.0 ou plus), **Paramètres › Accès à distance** : entrez l'adresse et le code.

Pour les autres personnes : **Compte › Inviter quelqu'un** donne un lien à usage unique. Le bouton « Mot de passe » à côté d'un nom donne un lien pour en choisir un nouveau.

## Mettre à jour

Dans Portainer, ouvrez la stack, **Update the stack**, et cochez **Re-pull image**. Les comptes et les données sont dans le volume `data`.

## Développement

Node 24, sans dépendance.

```sh
node --test
DATA_DIR=./data INSECURE_HTTP=1 node server.mjs   # http://localhost:8080
```

`INSECURE_HTTP=1` ne sert qu'aux essais sur sa propre machine.
