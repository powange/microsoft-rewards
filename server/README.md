# Accès à distance

Un petit serveur à héberger chez soi pour suivre Rewards Autoplay depuis un téléphone : points, tâches, séries, quêtes, historique, et de quoi agir sur le PC : actualiser, lancer une tâche ou une étape de quête, enchaîner les recherches (une par appui, points relus après chacune, arrêt à tout moment), cocher les quêtes Xbox du jour, voir et fermer les fenêtres de tâches ouvertes.

Chaque personne a son compte et son PC ; personne ne voit les données des autres. L'application Windows se connecte elle-même au serveur : rien à ouvrir sur le PC. Les mots de passe, cookies et jetons Microsoft restent sur le PC ; le serveur reçoit seulement ce qu'il affiche (solde, tâches, quêtes, suivi Xbox, nom du compte).

## Installer avec Portainer et Nginx Proxy Manager

1. Le conteneur rejoint le réseau Docker `proxy-network`, celui de Nginx Proxy Manager. S'il porte un autre nom chez vous (Portainer, **Networks**), changez-le à la fin du fichier.
2. **Stacks › Add stack › Web editor** : collez le contenu de [compose.yml](compose.yml), puis **Deploy the stack**.
3. Dans Nginx Proxy Manager, **Add Proxy Host** :
   - Domain Names : votre adresse, par exemple `rewards.exemple.fr` ;
   - Scheme `http`, Forward Hostname `rewards-autoplay`, Forward Port `8080` ;
   - onglet SSL : un certificat, et **Force SSL**.
   - Laissez **Access List** sur « Publicly Accessible » : une protection par mot de passe du proxy bloquerait l'application.
4. Dans Portainer, ouvrez les journaux du conteneur `rewards-autoplay` : le code de première installation y est affiché. Ouvrez votre adresse, entrez ce code et créez le compte administrateur.
5. Sur le site, **Compte › Associer mon PC**. Dans l'application Windows (0.7.0 ou plus), **Paramètres › Accès à distance** : entrez l'adresse et le code.

Pour les autres personnes : **Compte › Inviter quelqu'un** donne un lien à usage unique. Le bouton « Mot de passe » à côté d'un nom donne un lien pour en choisir un nouveau.

## Mettre à jour

À la main : dans Portainer, ouvrez la stack et redéployez-la (**Update the stack** ou **Pull and redeploy**). Les comptes et les données sont dans le volume `data`.

Automatiquement, à chaque nouvelle version du serveur (Portainer Community suffit) :

1. La stack doit être créée avec **Repository** : URL `https://github.com/powange/microsoft-rewards`, référence `refs/heads/main`, Compose path `server/compose.yml`. Pour remplacer une stack créée avec le Web editor, supprimez-la **sans supprimer ses volumes**, puis recréez-la avec **le même nom** : les données sont retrouvées.
2. Activez **GitOps updates**, mécanisme **Webhook**, et copiez l'adresse.
3. Sur GitHub, **Settings › Secrets and variables › Actions**, mettez cette adresse dans le secret `PORTAINER_WEBHOOK_URL`. Elle doit commencer par `https://` et être joignable depuis Internet.

## Développement

Node 24, sans dépendance.

```sh
node --test
DATA_DIR=./data INSECURE_HTTP=1 node server.mjs   # http://localhost:8080
```

`INSECURE_HTTP=1` ne sert qu'aux essais sur sa propre machine.
